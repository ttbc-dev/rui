//! Contract tests for the Relate-backed graph store (issue #17).
//!
//! A committed fixture batch is visible after reopen with identical
//! identities; a mid-transaction failure leaves the prior graph and
//! checkpoint byte-identical; digest and revision-sequence conflicts are
//! rejected; declared gaps keep absent endpoints out of the graph; reads
//! select the highest `revision_seq` while prior revisions stay
//! retrievable; tombstones hide records from current reads without
//! deleting history.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rui::graph::{CommitInput, GraphStore, RecordLink, RecordRevision, SourceState};
use rui::model::{EdgeKind, EvidenceBatch, Revision, SourceId};
use rui::output::ExitClass;
use rui::protocol::{self, ExportPage};
use rui::sync::{WireBatch, normalize};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

fn page(path: &str) -> ExportPage {
    let doc: serde_json::Value =
        serde_json::from_slice(&fs::read(dir().join(path)).unwrap()).unwrap();
    serde_json::from_value(doc["envelope"]["result"].clone()).unwrap()
}

/// The populated corpus through the real P4 path: wire pages → normalize
/// → `EvidenceBatch`, plus the wire-level record revisions the ledger
/// commits alongside it.
fn populated() -> (EvidenceBatch, Vec<RecordRevision>) {
    let pages = [
        page("populated/export-page-01.json"),
        page("populated/export-page-02.json"),
    ];
    let batch = normalize(&WireBatch::new(&pages)).unwrap();
    let mut records = Vec::new();
    for page in &pages {
        for r in &page.entities {
            records.push(RecordRevision {
                source_id: r.source_id.clone(),
                revision: r.revision.clone(),
                revision_seq: r.revision_seq,
                body_sha256: r.body_sha256.clone(),
                link: None,
            });
        }
        for r in &page.links {
            let body = rui::protocol::parse_record(r, rui::protocol::RecordKind::Link).unwrap();
            let (relation, from, to, tombstone) = match body.data {
                rui::protocol::RecordData::Link { relation, from, to } => {
                    (relation, from, to, false)
                }
                rui::protocol::RecordData::LinkTombstone {
                    relation, from, to, ..
                } => (relation, from, to, true),
                _ => unreachable!(),
            };
            records.push(RecordRevision {
                source_id: r.source_id.clone(),
                revision: r.revision.clone(),
                revision_seq: r.revision_seq,
                body_sha256: r.body_sha256.clone(),
                link: Some(rui::graph::RecordLink {
                    relation: serde_json::to_value(relation)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_string(),
                    from_source_id: from.source_id,
                    from_revision: from.revision,
                    to_source_id: to.source_id,
                    to_revision: to.revision,
                    tombstone,
                }),
            });
        }
    }
    (batch, records)
}

fn source_state(checkpoint: &str, receipt: &str) -> SourceState {
    SourceState {
        installation_id: "install-fixture".to_string(),
        store_epoch: "epoch-fixture".to_string(),
        protocol_version: "evidence-export/1".to_string(),
        mapping_version: "1".to_string(),
        checkpoint: checkpoint.to_string(),
        snapshot_seq: 40,
        last_sync: 1_700_000_000,
        receipt_id: Some(receipt.to_string()),
        record_count: 45,
        artifact_count: 2,
    }
}

fn open(dir: &tempfile::TempDir) -> GraphStore {
    GraphStore::open(&dir.path().join("graph")).unwrap()
}

fn commit(
    store: &mut GraphStore,
    batch: &EvidenceBatch,
    records: &[RecordRevision],
    ss: &SourceState,
) -> Result<(), rui::output::RuiError> {
    store.commit(&CommitInput {
        batch,
        records,
        source_state: ss,
    })
}

/// Relative-path → content-digest map over every file under `root`. Used
/// to prove an aborted commit changed nothing on disk.
fn dir_digest(root: &Path) -> BTreeMap<String, String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    if root.exists() {
        walk(root, &mut files);
    }
    files
        .into_iter()
        .map(|f| {
            let rel = f.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            (rel, protocol::sha256(&fs::read(&f).unwrap()))
        })
        .collect()
}

#[test]
fn committed_batch_is_visible_after_reopen_with_identical_identities() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");

    commit(&mut open(&dir), &batch, &records, &ss).unwrap();
    // Fresh handle over the same directory — the reopen the AC describes.
    let store = open(&dir);

    assert_eq!(store.source_state().unwrap(), Some(ss));

    let index = store.stored_index().unwrap();
    for node in &batch.nodes {
        let id = &node.provenance.identity;
        let key = (
            id.source_id.as_str().to_string(),
            id.revision.as_str().to_string(),
        );
        assert_eq!(
            index.nodes.get(&key),
            Some(&node.id),
            "stored index misses node {key:?}"
        );
        assert_eq!(
            store
                .node_revision(id.source_id.as_str(), id.revision.as_str())
                .unwrap()
                .as_ref(),
            Some(node),
            "node revision {key:?} changed across reopen"
        );
    }
    for edge in &batch.edges {
        let id = &edge.provenance.identity;
        let emitted = store
            .edge_revisions(id.source_id.as_str(), id.revision.as_str())
            .unwrap();
        assert!(
            emitted.contains(edge),
            "edge {} lost across reopen",
            edge.id
        );
        assert_eq!(store.edge(edge.id.as_str()).unwrap().as_ref(), Some(edge));
    }
    // Folded records and links exist in the ledger without node identity.
    assert!(
        index
            .non_nodes
            .contains(&("work".to_string(), "r1".to_string()))
    );
    assert!(
        index
            .non_nodes
            .contains(&("invoke-a".to_string(), "r1".to_string()))
    );
    assert!(
        index
            .non_nodes
            .contains(&("link-exec-invoke-a".to_string(), "r1".to_string()))
    );

    let coverage = store.coverage().unwrap();
    assert_eq!(coverage.len(), batch.coverage.len());
    for c in &batch.coverage {
        assert!(
            coverage.contains(c),
            "coverage row lost across reopen: {c:?}"
        );
    }
}

/// Number of write statements `write_batch` executes for `batch`: the
/// record statement, one per node kind with rows, one per edge kind with
/// rows, the coverage statement when non-empty, and the source-state
/// statement. Passing this as `fail_after` injects the invalid statement
/// right after the checkpoint write.
fn write_statements(batch: &EvidenceBatch) -> usize {
    let mut node_kinds = Vec::new();
    for node in &batch.nodes {
        if let Some(kind) = node.data.kind()
            && !node_kinds.contains(&kind)
        {
            node_kinds.push(kind);
        }
    }
    let mut edge_kinds = Vec::new();
    for edge in &batch.edges {
        if !edge_kinds.contains(&edge.kind) {
            edge_kinds.push(edge.kind);
        }
    }
    1 + node_kinds.len() + edge_kinds.len() + usize::from(!batch.coverage.is_empty()) + 1
}

#[test]
fn injected_failure_inside_the_transaction_leaves_prior_state_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss1 = source_state("checkpoint-populated", "sync-1");
    let mut ss2 = source_state("checkpoint-never-committed", "sync-2");
    ss2.record_count = 47;
    let mut store = open(&dir);
    commit(&mut store, &batch, &records, &ss1).unwrap();
    let before = dir_digest(&dir.path().join("graph"));
    let edges_before = store.edge_count().unwrap();
    let coverage_before = store.coverage().unwrap().len();

    // Stage genuinely new content on top of the committed batch so every
    // write statement runs before the injected failure: a new node, a new
    // link edge to an existing endpoint, a new coverage row and the new
    // source-state checkpoint (ss2).
    let mut batch2 = batch.clone();
    let mut records2 = records.clone();
    let mut node = batch.nodes[0].clone();
    node.provenance.identity.source_id = SourceId("rollback-new".to_string());
    node.provenance.identity.revision = Revision("r1".to_string());
    node.provenance.identity.revision_seq = 1;
    node.provenance.body_sha256 = rui::model::Digest("a".repeat(64));
    node.id = node.provenance.identity.node_id();
    batch2.nodes.push(node.clone());
    records2.push(RecordRevision {
        source_id: "rollback-new".to_string(),
        revision: "r1".to_string(),
        revision_seq: 1,
        body_sha256: node.provenance.body_sha256.as_str().to_string(),
        link: None,
    });

    let mut edge = batch.edges[0].clone();
    edge.provenance.identity.source_id = SourceId("link-rollback-new".to_string());
    edge.provenance.identity.revision = Revision("r1".to_string());
    edge.provenance.identity.revision_seq = 1;
    edge.provenance.body_sha256 = rui::model::Digest("b".repeat(64));
    edge.id = edge
        .provenance
        .identity
        .edge_id(edge.kind, &edge.from, &edge.to);
    batch2.edges.push(edge.clone());
    records2.push(RecordRevision {
        source_id: "link-rollback-new".to_string(),
        revision: "r1".to_string(),
        revision_seq: 1,
        body_sha256: edge.provenance.body_sha256.as_str().to_string(),
        link: None,
    });

    let mut coverage = batch.coverage[0].clone();
    coverage.reason = "rollback-new coverage row".to_string();
    batch2.coverage.push(coverage);

    let statements = write_statements(&batch2);
    let err = store
        .commit_fail_at(
            &CommitInput {
                batch: &batch2,
                records: &records2,
                source_state: &ss2,
            },
            statements,
        )
        .unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Store);

    assert_eq!(
        dir_digest(&dir.path().join("graph")),
        before,
        "an aborted commit must not touch the published graph"
    );
    // The checkpoint is a field of the same transaction: it did not move.
    assert_eq!(store.source_state().unwrap(), Some(ss1.clone()));
    assert!(store.node_revision("rollback-new", "r1").unwrap().is_none());
    assert_eq!(store.coverage().unwrap().len(), coverage_before);

    // A fresh process sees exactly the first commit — nothing staged escaped.
    // (The directory writer lock means "reopen" = drop then open, as a new
    // process would.)
    drop(store);
    let reopened = open(&dir);
    assert_eq!(reopened.source_state().unwrap(), Some(ss1));
    assert_eq!(
        reopened.stored_index().unwrap().nodes.len(),
        batch.nodes.len()
    );
    assert_eq!(reopened.edge_count().unwrap(), edges_before);
    assert!(
        !reopened
            .ledger_rows()
            .unwrap()
            .iter()
            .any(|r| r.source_id == "rollback-new" || r.source_id == "link-rollback-new")
    );
    assert!(
        !reopened
            .coverage()
            .unwrap()
            .iter()
            .any(|c| c.reason == "rollback-new coverage row")
    );
}

#[test]
fn same_identity_different_digest_and_seq_conflicts_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);
    commit(&mut store, &batch, &records, &ss).unwrap();
    let ledger_before = store.ledger_rows().unwrap();

    // Same (source_id, revision) redelivered with a different digest —
    // record and provenance move together so the input stays
    // self-consistent and the stored-vs-input digest check is the one
    // that fires.
    let mut tampered = records.clone();
    let mut batch_t = batch.clone();
    let pos = tampered
        .iter()
        .position(|r| r.source_id == "finding-a" && r.revision == "r1")
        .unwrap();
    tampered[pos].body_sha256 = "f".repeat(64);
    for node in &mut batch_t.nodes {
        if node.provenance.identity.source_id.as_str() == "finding-a"
            && node.provenance.identity.revision.as_str() == "r1"
        {
            node.provenance.body_sha256 = rui::model::Digest("f".repeat(64));
        }
    }
    let err = commit(&mut store, &batch_t, &tampered, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);
    assert_eq!(store.ledger_rows().unwrap(), ledger_before);

    // Same (source_id, revision_seq) naming a different revision — the
    // input stays self-consistent (batch provenance renamed with it) so
    // the stored-vs-input seq check is the one that fires.
    let mut collided = records.clone();
    let pos = collided
        .iter()
        .position(|r| r.source_id == "finding-a" && r.revision_seq == 1)
        .unwrap();
    collided[pos].revision = "rX".to_string();
    let mut batch_x = batch.clone();
    for node in &mut batch_x.nodes {
        if node.provenance.identity.source_id.as_str() == "finding-a"
            && node.provenance.identity.revision.as_str() == "r1"
        {
            node.provenance.identity.revision = Revision("rX".to_string());
            node.id = node.provenance.identity.node_id();
        }
    }
    let err = commit(&mut store, &batch_x, &collided, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);
    assert_eq!(store.ledger_rows().unwrap(), ledger_before);

    // A batch from a different epoch: a separate home is required (RM-4).
    let mut epoch = source_state("checkpoint-populated", "sync-2");
    epoch.store_epoch = "epoch-other".to_string();
    let err = commit(&mut store, &batch, &records, &epoch).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);

    // A batch from a different installation, same rule.
    let mut inst = source_state("checkpoint-populated", "sync-2");
    inst.installation_id = "install-other".to_string();
    let err = commit(&mut store, &batch, &records, &inst).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);

    // Conflict inside the input itself — no stored history needed. Two
    // records with the same identity but different digests are RM-7
    // regardless of order, and regardless of which copy the batch
    // provenance happens to agree with: the disagreeing key must reach
    // `check_conflicts` (exit 5), never be classified as a schema error
    // (exit 2).
    let base = records[0].clone();
    // The duplicated/identical inputs below carry 46 ledger rows; their
    // source state must say so or the record-count consistency check
    // fires before the conflict semantics under test.
    let mut ss46 = ss.clone();
    ss46.record_count = 46;
    for field in ["digest", "revision_seq"] {
        let mut tampered = base.clone();
        match field {
            "digest" => tampered.body_sha256 = "e".repeat(64),
            _ => tampered.revision_seq += 100,
        }
        for provenance_agrees_with in ["first", "second"] {
            let dir2 = tempfile::tempdir().unwrap();
            let mut duplicated: Vec<RecordRevision> = records
                .iter()
                .filter(|r| !(r.source_id == base.source_id && r.revision == base.revision))
                .cloned()
                .collect();
            if provenance_agrees_with == "first" {
                duplicated.push(base.clone());
                duplicated.push(tampered.clone());
            } else {
                duplicated.push(tampered.clone());
                duplicated.push(base.clone());
            }
            let err = commit(&mut open(&dir2), &batch, &duplicated, &ss46).unwrap_err();
            assert_eq!(
                err.exit_class(),
                ExitClass::Conflict,
                "duplicate {field} disagreement must be a conflict when provenance agrees with the {provenance_agrees_with} copy"
            );
            assert!(open(&dir2).source_state().unwrap().is_none());
            assert!(open(&dir2).ledger_rows().unwrap().is_empty());
        }
    }

    // Identical duplicate records are not a disagreement and commit
    // normally.
    let dir3 = tempfile::tempdir().unwrap();
    let mut identical = records.clone();
    identical.push(base);
    commit(&mut open(&dir3), &batch, &identical, &ss46).unwrap();
    assert!(!open(&dir3).ledger_rows().unwrap().is_empty());
}

#[test]
fn duplicate_intra_input_identity_is_conflict_regardless_of_order() {
    // RM-7: the same identity delivered twice with differing digests is
    // an integrity conflict (exit 5) in either delivery order. In
    // particular, when the batch provenance carries the *second* twin's
    // digest the first-delivery-wins provenance check must not pre-empt
    // the conflict with a schema error.
    let (batch, records) = populated();
    let original = records
        .iter()
        .find(|r| r.source_id == "finding-a" && r.revision == "r1")
        .unwrap()
        .clone();
    let mut conflicting = original.clone();
    conflicting.body_sha256 = "e".repeat(64);

    for conflicting_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open(&dir);
        let mut input_records = records.clone();
        if conflicting_first {
            input_records.insert(0, conflicting.clone());
        } else {
            input_records.push(conflicting.clone());
        }
        let mut batch_t = batch.clone();
        for node in &mut batch_t.nodes {
            if node.provenance.identity.source_id.as_str() == "finding-a"
                && node.provenance.identity.revision.as_str() == "r1"
            {
                node.provenance.body_sha256 = rui::model::Digest(conflicting.body_sha256.clone());
            }
        }
        let mut ss = source_state("checkpoint-populated", "sync-1");
        ss.record_count = input_records.len() as u64;
        let err = commit(&mut store, &batch_t, &input_records, &ss).unwrap_err();
        assert_eq!(
            err.exit_class(),
            ExitClass::Conflict,
            "conflicting_first={conflicting_first}"
        );
        assert!(store.ledger_rows().unwrap().is_empty());
        assert!(store.source_state().unwrap().is_none());
    }

    // The same disagreement on revision_seq alone is also RM-7, and
    // likewise independent of which twin the provenance matches.
    let mut seq_conflicting = original.clone();
    seq_conflicting.revision_seq += 1;
    for conflicting_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open(&dir);
        let mut input_records = records.clone();
        if conflicting_first {
            input_records.insert(0, seq_conflicting.clone());
        } else {
            input_records.push(seq_conflicting.clone());
        }
        let mut batch_t = batch.clone();
        for node in &mut batch_t.nodes {
            if node.provenance.identity.source_id.as_str() == "finding-a"
                && node.provenance.identity.revision.as_str() == "r1"
            {
                node.provenance.identity.revision_seq = seq_conflicting.revision_seq;
            }
        }
        let mut ss = source_state("checkpoint-populated", "sync-1");
        ss.record_count = input_records.len() as u64;
        let err = commit(&mut store, &batch_t, &input_records, &ss).unwrap_err();
        assert_eq!(err.exit_class(), ExitClass::Conflict);
        assert!(store.ledger_rows().unwrap().is_empty());
        assert!(store.source_state().unwrap().is_none());
    }

    // A twin with identical digest and sequence is an idempotent repeat,
    // not a conflict.
    let dir = tempfile::tempdir().unwrap();
    let mut input_records = records.clone();
    input_records.push(original);
    let mut ss = source_state("checkpoint-populated", "sync-1");
    ss.record_count = input_records.len() as u64;
    commit(&mut open(&dir), &batch, &input_records, &ss).unwrap();
}

#[test]
fn invalid_batch_rolls_back_and_gap_declared_endpoints_stay_out() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);

    // A ledger that misses a record the batch emits is a schema error and
    // nothing commits.
    let incomplete = &records[..records.len() - 1];
    let err = commit(&mut store, &batch, incomplete, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    assert!(store.ledger_rows().unwrap().is_empty());
    assert!(store.source_state().unwrap().is_none());

    // The valid batch commits.
    commit(&mut store, &batch, &records, &ss).unwrap();

    // finding-c/r1 was declared not_recorded — it is coverage, never a
    // node and not even a held (non-node) revision: declared gaps never
    // fabricate endpoints.
    let index = store.stored_index().unwrap();
    let key = ("finding-c".to_string(), "r1".to_string());
    assert!(!index.nodes.contains_key(&key));
    assert!(!index.non_nodes.contains(&key));
    assert!(store.node_revision("finding-c", "r1").unwrap().is_none());
    assert!(store.coverage().unwrap().iter().any(|c| {
        c.code == rui::model::CoverageCode::NotRecorded
            && matches!(
                &c.scope,
                rui::model::CoverageScope::Revision { source_id, .. }
                    if source_id.as_str() == "finding-c"
            )
    }));
}

#[test]
fn higher_revision_is_selected_and_prior_revisions_stay_retrievable() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let mut store = open(&dir);
    commit(
        &mut store,
        &batch,
        &records,
        &source_state("checkpoint-populated", "sync-1"),
    )
    .unwrap();

    // finding-a r2 (seq 2) supersedes r1; both remain readable.
    let r1 = batch
        .nodes
        .iter()
        .find(|n| {
            n.provenance.identity.source_id.as_str() == "finding-a"
                && n.provenance.identity.revision.as_str() == "r1"
        })
        .unwrap();
    let r2 = batch
        .nodes
        .iter()
        .find(|n| {
            n.provenance.identity.source_id.as_str() == "finding-a"
                && n.provenance.identity.revision.as_str() == "r2"
        })
        .unwrap();
    assert_eq!(store.current_node("finding-a").unwrap().as_ref(), Some(r2));
    assert_eq!(
        store.node_revision("finding-a", "r1").unwrap().as_ref(),
        Some(r1)
    );

    // The link correction binds the retracted r2 as current; the asserted
    // r1 stays readable by revision.
    let e1 = batch
        .edges
        .iter()
        .find(|e| {
            e.provenance.identity.source_id.as_str() == "link-round-repair-c"
                && e.provenance.identity.revision.as_str() == "r1"
        })
        .unwrap();
    assert!(
        store
            .current_edges("link-round-repair-c")
            .unwrap()
            .0
            .is_empty(),
        "a retracted current revision emits no current edges"
    );
    assert!(
        store
            .edge_revisions("link-round-repair-c", "r1")
            .unwrap()
            .contains(e1)
    );
}

#[test]
fn link_tombstone_without_edges_retracts_earlier_assertions() {
    // A tombstone revision that emits no edge (e.g. a gap-covered
    // endpoint or a withheld binding) still retracts the bindings its
    // asserted revisions emitted: asserted/current reads key on the
    // record's latest ledger revision, not the greatest edge revision.
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let mut store = open(&dir);
    commit(
        &mut store,
        &batch,
        &records,
        &source_state("checkpoint-populated", "sync-1"),
    )
    .unwrap();

    // binding-check-a r1 emitted asserted VALIDATES edges.
    let (before, _) = store.asserted_edges(EdgeKind::Validates).unwrap();
    assert!(
        before
            .iter()
            .any(|e| e.provenance.identity.source_id.as_str() == "binding-check-a")
    );

    // r2 is a tombstone that emitted nothing: the batch carries no edge
    // revision for it — only the ledger row.
    let asserted = records
        .iter()
        .find(|r| r.source_id == "binding-check-a")
        .unwrap();
    let tombstone_records = vec![RecordRevision {
        source_id: asserted.source_id.clone(),
        revision: "r2".to_string(),
        revision_seq: 2,
        body_sha256: asserted.body_sha256.clone(),
        link: Some(RecordLink {
            tombstone: true,
            ..asserted.link.clone().unwrap()
        }),
    }];
    let tombstone_batch = EvidenceBatch {
        installation: batch.installation.clone(),
        epoch: batch.epoch.clone(),
        snapshot_seq: 41,
        nodes: vec![],
        edges: vec![],
        coverage: vec![],
    };
    let mut ss2 = source_state("checkpoint-2", "sync-2");
    ss2.snapshot_seq = tombstone_batch.snapshot_seq;
    ss2.record_count = tombstone_records.len() as u64;
    commit(&mut store, &tombstone_batch, &tombstone_records, &ss2).unwrap();

    let (after, _) = store.asserted_edges(EdgeKind::Validates).unwrap();
    assert!(
        !after
            .iter()
            .any(|e| e.provenance.identity.source_id.as_str() == "binding-check-a")
    );
    assert!(store.current_edges("binding-check-a").unwrap().0.is_empty());
    // History is kept: the r1 edge revision is still retrievable.
    assert!(
        !store
            .edge_revisions("binding-check-a", "r1")
            .unwrap()
            .is_empty()
    );

    // A later re-asserted revision that emits no edge — the binding
    // rechecked against a head it no longer matches, for example — must
    // not resurrect the stale r1 edge either.
    let reassert_records = vec![RecordRevision {
        revision: "r3".to_string(),
        revision_seq: 3,
        link: Some(RecordLink {
            tombstone: false,
            ..asserted.link.clone().unwrap()
        }),
        ..asserted.clone()
    }];
    let mut reassert_batch = tombstone_batch.clone();
    reassert_batch.snapshot_seq = 42;
    let mut ss3 = source_state("checkpoint-3", "sync-3");
    ss3.snapshot_seq = reassert_batch.snapshot_seq;
    ss3.record_count = reassert_records.len() as u64;
    commit(&mut store, &reassert_batch, &reassert_records, &ss3).unwrap();
    let (still, _) = store.asserted_edges(EdgeKind::Validates).unwrap();
    assert!(
        !still
            .iter()
            .any(|e| e.provenance.identity.source_id.as_str() == "binding-check-a")
    );
}

#[test]
fn zero_edge_current_revision_reads_empty_not_the_previous_revisions_edges() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let mut store = open(&dir);
    commit(
        &mut store,
        &batch,
        &records,
        &source_state("checkpoint-populated", "sync-1"),
    )
    .unwrap();

    // Pick a link whose r1 emitted an asserted edge and that has no later
    // revision in the fixture, so r2 below is genuinely new.
    let anchor = batch
        .edges
        .iter()
        .find(|e| {
            matches!(e.state, rui::model::EdgeState::Asserted)
                && records
                    .iter()
                    .filter(|r| r.source_id == e.provenance.identity.source_id.as_str())
                    .count()
                    == 1
        })
        .unwrap();
    let source_id = anchor.provenance.identity.source_id.as_str().to_string();
    let r1 = anchor.provenance.identity.revision.as_str().to_string();
    let r1_seq = anchor.provenance.identity.revision_seq;
    let r1_edges: Vec<_> = store.edge_revisions(&source_id, &r1).unwrap();
    assert!(r1_edges.contains(anchor));
    // Before the newer revision exists the current read sees r1: this is
    // the observation the old edge-derived selection also made.
    assert_eq!(store.current_edges(&source_id).unwrap().0, r1_edges);

    // r2 of the same source_id carries no edge at all — the shape
    // normalize emits for a gap-covered endpoint or an unplaceable
    // stored-only container. The ledger still records the revision.
    let r2 = "r2";
    let r2_record = RecordRevision {
        source_id: source_id.clone(),
        revision: r2.to_string(),
        revision_seq: r1_seq + 1,
        body_sha256: "d".repeat(64),
        link: None,
    };
    let r2_batch = EvidenceBatch {
        installation: batch.installation.clone(),
        epoch: batch.epoch.clone(),
        snapshot_seq: batch.snapshot_seq + 1,
        nodes: vec![],
        edges: vec![],
        coverage: vec![],
    };
    let mut ss2 = source_state("checkpoint-zero-edge", "sync-2");
    ss2.snapshot_seq = r2_batch.snapshot_seq;
    ss2.record_count = 1;
    commit(&mut store, &r2_batch, &[r2_record], &ss2).unwrap();

    // Known-absent: the ledger names r2 as current and r2 emitted no
    // edge, so the current read is empty — never r1's asserted edge.
    assert!(
        store.current_edges(&source_id).unwrap().0.is_empty(),
        "a zero-edge current revision must read as empty, not as the previous revision"
    );
    assert!(store.edge_revisions(&source_id, r2).unwrap().is_empty());
    assert_eq!(store.edge_revisions(&source_id, &r1).unwrap(), r1_edges);
    let ledger = store.ledger_rows().unwrap();
    let r2_row = ledger
        .iter()
        .find(|r| r.source_id == source_id && r.revision == r2)
        .expect("the zero-edge current revision must be in the ledger");
    assert_eq!(r2_row.revision_seq, r1_seq + 1);
    // planned_records derives role from emitted edges, so a zero-edge
    // link revision is stored as folded; the read must not filter on role.
    assert_eq!(r2_row.role, "folded");

    // Unknown: no committed ledger row means the current revision is not
    // known, and the read is likewise empty.
    assert!(store.current_edges("never-stored").unwrap().0.is_empty());
    assert!(!ledger.iter().any(|r| r.source_id == "never-stored"));
}

#[test]
fn tombstoned_record_disappears_from_current_reads_but_keeps_history() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let mut store = open(&dir);
    commit(
        &mut store,
        &batch,
        &records,
        &source_state("checkpoint-populated", "sync-1"),
    )
    .unwrap();

    // finding-b r2 is the entity tombstone.
    let r1 = batch
        .nodes
        .iter()
        .find(|n| {
            n.provenance.identity.source_id.as_str() == "finding-b"
                && n.provenance.identity.revision.as_str() == "r1"
        })
        .unwrap();
    assert_eq!(store.current_node("finding-b").unwrap(), None);
    assert_eq!(
        store.node_revision("finding-b", "r1").unwrap().as_ref(),
        Some(r1)
    );
    // The tombstone revision itself is retrievable history.
    let tombstone = store.node_revision("finding-b", "r2").unwrap().unwrap();
    assert!(matches!(
        tombstone.data,
        rui::model::NodeData::Retracted { .. }
    ));
}

#[test]
fn recommit_is_idempotent_and_all_values_are_bound_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);

    commit(&mut store, &batch, &records, &ss).unwrap();
    commit(&mut store, &batch, &records, &ss).unwrap();
    assert_eq!(store.stored_index().unwrap().nodes.len(), batch.nodes.len());
    assert_eq!(store.edge_count().unwrap(), batch.edges.len() as u64);
    assert_eq!(store.coverage().unwrap().len(), batch.coverage.len());

    // A source_id full of Cypher metacharacters round-trips untouched —
    // everything is a bound parameter, never interpolated text.
    let evil = "x'); MATCH (n) DETACH DELETE n; //";
    let mut node = batch.nodes[0].clone();
    node.provenance.identity.source_id = SourceId(evil.to_string());
    node.provenance.identity.revision = Revision("r9".to_string());
    node.provenance.identity.revision_seq = 9;
    node.id = node.provenance.identity.node_id();
    let evil_batch = EvidenceBatch {
        installation: batch.installation.clone(),
        epoch: batch.epoch.clone(),
        snapshot_seq: 41,
        nodes: vec![node.clone()],
        edges: vec![],
        coverage: vec![],
    };
    let evil_records = vec![RecordRevision {
        source_id: evil.to_string(),
        revision: "r9".to_string(),
        revision_seq: 9,
        body_sha256: node.provenance.body_sha256.as_str().to_string(),
        link: None,
    }];
    let mut ss2 = source_state("checkpoint-2", "sync-2");
    ss2.snapshot_seq = evil_batch.snapshot_seq;
    ss2.record_count = evil_records.len() as u64;
    commit(&mut store, &evil_batch, &evil_records, &ss2).unwrap();

    assert_eq!(
        store.node_revision(evil, "r9").unwrap().as_ref(),
        Some(&node)
    );
    // Nothing was deleted by an injected statement.
    assert_eq!(
        store.stored_index().unwrap().nodes.len(),
        batch.nodes.len() + 1
    );
}

#[test]
fn store_writes_only_under_the_graph_directory() {
    let dir = tempfile::tempdir().unwrap();
    let graph_dir = dir.path().join("graph");
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");

    let mut store = GraphStore::open(&graph_dir).unwrap();
    commit(&mut store, &batch, &records, &ss).unwrap();

    // The home's root contains only the graph/ directory the store owns:
    // every file the store created lives under it, nowhere else.
    let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(entries.len(), 1, "store wrote outside graph/: {entries:?}");
    assert_eq!(entries[0].as_ref().unwrap().file_name(), "graph");
    assert!(dir_digest(&graph_dir).values().count() > 0);
}

#[test]
fn unresolvable_edge_endpoint_rejects_the_whole_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (mut batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);

    // Corrupt one edge's endpoint so it resolves to no emitted or stored
    // node revision. The edge MATCH would silently drop the row inside
    // the transaction — the commit must instead refuse it up front and
    // roll nothing forward, checkpoint included.
    batch.edges[0].to = rui::model::NodeId("0".repeat(64));
    let err = commit(&mut store, &batch, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    assert!(store.ledger_rows().unwrap().is_empty());
    assert!(store.source_state().unwrap().is_none());
    assert_eq!(store.edge_count().unwrap(), 0);
}

#[test]
fn ledger_record_disagreeing_with_provenance_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, mut records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);

    // Same identity, but the ledger's digest disagrees with what the
    // batch's provenance claims — the vertex and the ledger would
    // disagree about one record.
    let pos = records
        .iter()
        .position(|r| r.source_id == "finding-a" && r.revision == "r1")
        .unwrap();
    records[pos].body_sha256 = "b".repeat(64);
    let err = commit(&mut store, &batch, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    assert!(store.ledger_rows().unwrap().is_empty());
}

#[test]
fn remapped_record_role_is_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);
    commit(&mut store, &batch, &records, &ss).unwrap();

    // A record stored as folded arrives in a later batch mapped to a
    // node — the record is immutable, so what it mapped to cannot move:
    // the second commit is a conflict, not a silent ledger rewrite.
    let work = records
        .iter()
        .find(|r| r.source_id == "work" && r.revision == "r1")
        .unwrap();
    let mut batch2 = batch.clone();
    let mut node = batch.nodes[0].clone();
    node.provenance.identity.source_id = SourceId("work".to_string());
    node.provenance.identity.revision = Revision("r1".to_string());
    node.provenance.identity.revision_seq = work.revision_seq;
    node.provenance.body_sha256 = rui::model::Digest(work.body_sha256.clone());
    node.id = node.provenance.identity.node_id();
    batch2.nodes.push(node);
    let err = commit(&mut store, &batch2, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);
    // The ledger still maps work@r1 as folded.
    let index = store.stored_index().unwrap();
    assert!(
        index
            .non_nodes
            .contains(&("work".to_string(), "r1".to_string()))
    );
}

#[test]
fn commit_rejects_a_source_state_that_diverges_from_the_batch() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let mut store = open(&dir);

    // The checkpoint's snapshot must be the batch's snapshot: a
    // divergence would publish a cursor that skips or replays records.
    let mut ss = source_state("checkpoint-x", "sync-x");
    ss.snapshot_seq = batch.snapshot_seq + 1;
    let err = commit(&mut store, &batch, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);

    // The ledger input must be the export's whole record list: its
    // length is the only completeness signal at this boundary.
    let mut ss = source_state("checkpoint-x", "sync-x");
    ss.record_count = records.len() as u64 + 1;
    let err = commit(&mut store, &batch, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);

    assert!(store.source_state().unwrap().is_none());
    assert!(store.ledger_rows().unwrap().is_empty());
}

#[test]
fn commit_rejects_ids_and_provenance_foreign_to_the_batch() {
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);

    // A node id that is not the deterministic derivation of its
    // provenance would publish the vertex under an arbitrary identity.
    let mut batch_bad = batch.clone();
    batch_bad.nodes[0].id = rui::model::NodeId("not-the-derived-id".to_string());
    let err = commit(&mut store, &batch_bad, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);

    // Same for an edge id.
    let mut batch_bad = batch.clone();
    batch_bad.edges[0].id = rui::model::EdgeId("not-the-derived-id".to_string());
    let err = commit(&mut store, &batch_bad, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);

    // Provenance naming another installation is a foreign identity even
    // when the id derivation is recomputed honestly.
    let mut batch_bad = batch.clone();
    for node in &mut batch_bad.nodes {
        node.provenance.identity.installation =
            rui::model::InstallationId("install-other".to_string());
        node.id = node.provenance.identity.node_id();
    }
    let err = commit(&mut store, &batch_bad, &records, &ss).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);

    assert!(store.source_state().unwrap().is_none());
}

#[test]
fn folded_record_redelivered_as_link_is_not_a_remap_conflict() {
    // A link revision whose endpoints were gap-covered stores as
    // `folded` (existence-only). When the same immutable revision
    // redelivers after its endpoints resolve, the planned role becomes
    // `link` — both roles are existence-only for endpoint resolution,
    // so this is an idempotent placement, never an RM-7 remap conflict.
    let dir = tempfile::tempdir().unwrap();
    let (batch, records) = populated();
    let ss = source_state("checkpoint-populated", "sync-1");
    let mut store = open(&dir);
    commit(&mut store, &batch, &records, &ss).unwrap();

    // work@r1 is a folded record in the populated corpus.
    let mut work = records
        .iter()
        .find(|r| r.source_id == "work" && r.revision == "r1")
        .unwrap()
        .clone();
    // Role derives from the record's wire kind: supplying link provenance
    // makes the planned role `link`.
    work.link = Some(RecordLink {
        relation: "FIXES".to_string(),
        from_source_id: "finding-a".to_string(),
        from_revision: "r1".to_string(),
        to_source_id: "work".to_string(),
        to_revision: "r1".to_string(),
        tombstone: false,
    });

    // Redeliver it as the provenance of a new asserted edge between two
    // already-stored nodes: the ledger now plans role `link`.
    let mut edge = batch.edges[0].clone();
    edge.provenance.identity.source_id = SourceId(work.source_id.clone());
    edge.provenance.identity.revision = Revision(work.revision.clone());
    edge.provenance.identity.revision_seq = work.revision_seq;
    edge.provenance.body_sha256 = rui::model::Digest(work.body_sha256.clone());
    edge.id = edge
        .provenance
        .identity
        .edge_id(edge.kind, &edge.from, &edge.to);
    // The delta's ledger input is just the redelivered record — the
    // export's whole record list for this sync.
    let records2 = vec![work.clone()];
    let mut ss2 = source_state("checkpoint-redelivery", "sync-2");
    ss2.snapshot_seq = batch.snapshot_seq;
    ss2.record_count = records2.len() as u64;
    let batch2 = EvidenceBatch {
        installation: batch.installation.clone(),
        epoch: batch.epoch.clone(),
        snapshot_seq: batch.snapshot_seq,
        nodes: vec![],
        edges: vec![edge],
        coverage: vec![],
    };
    commit(&mut store, &batch2, &records2, &ss2).unwrap();

    // The stored ledger row picks up the `link` role — the redelivery
    // placed the edge it can now resolve instead of conflicting.
    let row = store
        .ledger_rows()
        .unwrap()
        .into_iter()
        .find(|r| r.source_id == "work" && r.revision == "r1")
        .unwrap();
    assert_eq!(row.role, "link");
}

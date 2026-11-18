//! Contract tests for the domain model and normalize mapping (#13).
//!
//! The populated fixture batch must normalize to the expected node/edge
//! counts with only source-asserted relations; gap-declared endpoints stay
//! out of the graph while undeclared dangling endpoints are rejected;
//! corrections and tombstones retain prior revisions; and
//! model_interpretation keeps its assertion kind without marking a
//! verification successful.

use protocol::sha256;
use rui::model::{
    AssertionKind, CoverageCode, CoverageScope, Edge, EdgeKind, EdgeState, EvidenceBatch, Node,
    NodeData, RemediationStatus,
};
use rui::protocol::{
    self, Assertion, EntityPayload, ExportPage, ProtocolVersion, Record, RecordBody, RecordData,
    RecordKind, Relation, RevisionRef, State, VerificationScope,
};
use rui::sync::{NormalizeError, WireBatch, normalize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

fn page(path: &str) -> ExportPage {
    let doc: serde_json::Value =
        serde_json::from_slice(&fs::read(dir().join(path)).unwrap()).unwrap();
    serde_json::from_value(doc["envelope"]["result"].clone()).unwrap()
}

fn populated_pages() -> Vec<ExportPage> {
    vec![
        page("populated/export-page-01.json"),
        page("populated/export-page-02.json"),
    ]
}

fn kind_counts(nodes: &[Node]) -> BTreeMap<&'static str, usize> {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for node in nodes {
        let kind = match &node.data {
            NodeData::Run(_) => "run",
            NodeData::Requirement(_) => "requirement",
            NodeData::Invariant(_) => "invariant",
            NodeData::Finding(_) => "finding",
            NodeData::Remediation(_) => "remediation",
            NodeData::Verification(_) => "verification",
            NodeData::Outcome(_) => "outcome",
            NodeData::Retracted { .. } => "retracted",
        };
        *counts.entry(kind).or_default() += 1;
    }
    counts
}

fn edge_counts(edges: &[Edge]) -> BTreeMap<EdgeKind, usize> {
    let mut counts: BTreeMap<EdgeKind, usize> = BTreeMap::new();
    for edge in edges {
        *counts.entry(edge.kind).or_default() += 1;
    }
    counts
}

fn nodes_of<'a>(batch: &'a EvidenceBatch, source_id: &str) -> Vec<&'a Node> {
    batch
        .nodes
        .iter()
        .filter(|n| n.provenance.identity.source_id.as_str() == source_id)
        .collect()
}

fn edges_of<'a>(batch: &'a EvidenceBatch, source_id: &str) -> Vec<&'a Edge> {
    batch
        .edges
        .iter()
        .filter(|e| e.provenance.identity.source_id.as_str() == source_id)
        .collect()
}

#[test]
fn populated_fixture_normalizes_to_expected_graph() {
    let pages = populated_pages();
    let batch = normalize(&WireBatch::new(&pages)).unwrap();

    assert_eq!(batch.installation.as_str(), "install-fixture");
    assert_eq!(batch.epoch.as_str(), "epoch-fixture");
    assert_eq!(batch.snapshot_seq, 40);

    // 14 emitted entity records map to domain nodes; work, invocations and
    // rounds fold into runs; the finding-b r2 tombstone is a retracted node.
    let counts = kind_counts(&batch.nodes);
    assert_eq!(
        counts,
        BTreeMap::from([
            ("run", 2),
            ("requirement", 1),
            ("invariant", 1),
            ("finding", 3),
            ("remediation", 4),
            ("verification", 2),
            ("outcome", 1),
            ("retracted", 1),
        ]),
        "node counts: {counts:?}"
    );

    let edges = edge_counts(&batch.edges);
    assert_eq!(
        edges,
        BTreeMap::from([
            (EdgeKind::Addresses, 4),
            (EdgeKind::MustPreserve, 2),
            (EdgeKind::HasFinding, 2),
            (EdgeKind::HasRemediation, 8),
            (EdgeKind::HasVerification, 2),
            (EdgeKind::Violates, 1),
            (EdgeKind::Validates, 2),
            (EdgeKind::ResultedIn, 1),
        ]),
        "edge counts: {edges:?}"
    );

    // Invocations and rounds are attributes of their run, not nodes.
    let run_a = nodes_of(&batch, "exec-a")
        .into_iter()
        .find_map(|n| match &n.data {
            NodeData::Run(r) => Some(r),
            _ => None,
        })
        .unwrap();
    assert_eq!(run_a.invocations.len(), 1);
    assert_eq!(run_a.rounds.len(), 1);
    assert!(nodes_of(&batch, "invoke-a").is_empty());
    assert!(nodes_of(&batch, "round-a").is_empty());
}

#[test]
fn only_source_asserted_relations_exist() {
    let pages = populated_pages();
    let batch = normalize(&WireBatch::new(&pages)).unwrap();
    // Every edge's provenance is a link record the source emitted — the
    // corpus contains no other way to claim a relation.
    for edge in &batch.edges {
        let key = (
            edge.provenance.identity.source_id.as_str(),
            edge.provenance.identity.revision.as_str(),
        );
        let is_link = pages.iter().any(|p| {
            p.links
                .iter()
                .any(|r| (r.source_id.as_str(), r.revision.as_str()) == key)
        });
        assert!(is_link, "edge without a source link record: {key:?}");
    }
}

#[test]
fn gap_declared_endpoint_stays_out_with_coverage() {
    let pages = populated_pages();
    let batch = normalize(&WireBatch::new(&pages)).unwrap();

    // binding-repair-c targets finding-c/r1, declared not_recorded: no edge.
    assert!(edges_of(&batch, "binding-repair-c").is_empty());
    // The declared gap is preserved as coverage.
    assert!(batch.coverage.iter().any(|c| {
        c.code == CoverageCode::NotRecorded
            && matches!(
                &c.scope,
                CoverageScope::Revision { source_id, .. } if source_id.as_str() == "finding-c"
            )
    }));
    // Declared gaps never complete into edges: nothing points at a node for
    // a revision that was never emitted.
    let emitted: BTreeMap<_, _> = batch.nodes.iter().map(|n| (n.id.clone(), ())).collect();
    for edge in &batch.edges {
        assert!(emitted.contains_key(&edge.from));
        assert!(emitted.contains_key(&edge.to));
    }
}

#[test]
fn corrections_and_tombstones_retain_prior_revisions() {
    let pages = populated_pages();
    let batch = normalize(&WireBatch::new(&pages)).unwrap();

    // Correction: finding-a r1 (open) and r2 (accepted) both remain.
    let revisions = nodes_of(&batch, "finding-a");
    assert_eq!(revisions.len(), 2);
    // Entity tombstone: finding-b r1 stays as a finding; r2 is retracted.
    let finding_b = nodes_of(&batch, "finding-b");
    assert_eq!(finding_b.len(), 2);
    let retracted = finding_b
        .iter()
        .find(|n| matches!(n.data, NodeData::Retracted { .. }))
        .unwrap();
    assert_eq!(retracted.provenance.identity.revision.as_str(), "r2");
    // Link tombstone: the asserted edge r1 and the retracted edge r2 share
    // the link record's source_id lineage.
    let link_edges = edges_of(&batch, "link-round-repair-c");
    assert_eq!(link_edges.len(), 2);
    assert!(
        link_edges
            .iter()
            .any(|e| e.state == EdgeState::Asserted
                && e.provenance.identity.revision.as_str() == "r1")
    );
    assert!(link_edges.iter().any(|e| {
        matches!(e.state, EdgeState::Retracted { .. })
            && e.provenance.identity.revision.as_str() == "r2"
    }));
}

#[test]
fn model_interpretation_keeps_kind_without_marking_success() {
    let pages = populated_pages();
    let batch = normalize(&WireBatch::new(&pages)).unwrap();
    // outcome-b was recorded under model_interpretation: the kind survives.
    let outcome = nodes_of(&batch, "outcome-b").pop().unwrap();
    assert_eq!(
        outcome.provenance.assertion.kind(),
        AssertionKind::ModelInterpretation
    );

    // A model-interpreted "passed" check bound to a *failed* repair must
    // still produce only VALIDATES (is-target): the remediation's recorded
    // status is unchanged.
    let mut synthetic = synthetic_batch();
    let check = synthetic
        .entities
        .iter_mut()
        .find(|r| r.source_id == "check-m")
        .unwrap();
    check.body_json = check.body_json.replace(
        r#""kind":"observed""#,
        r#""kind":"model_interpretation","author":"m","tool":"t","version":"1","rationale":"r""#,
    );
    check.body_sha256 = sha256(check.body_json.as_bytes());
    let batch = normalize(&WireBatch::new(&[synthetic])).unwrap();
    assert_eq!(
        batch
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Validates)
            .count(),
        1
    );
    let repair = nodes_of(&batch, "repair-m").pop().unwrap();
    let NodeData::Remediation(rem) = &repair.data else {
        panic!("expected remediation")
    };
    assert_eq!(rem.status, RemediationStatus::Failed);
    let check_node = nodes_of(&batch, "check-m").pop().unwrap();
    assert_eq!(
        check_node.provenance.assertion.kind(),
        AssertionKind::ModelInterpretation
    );
}

#[test]
fn undeclared_dangling_endpoint_is_rejected() {
    let mut page = synthetic_batch();
    // Point the link's `to` at a revision that is neither emitted nor
    // declared absent.
    let link = page.links.first_mut().unwrap();
    link.body_json = link.body_json.replace(
        r#""source_id":"repair-m""#,
        r#""source_id":"repair-missing""#,
    );
    link.body_sha256 = sha256(link.body_json.as_bytes());
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::DanglingEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "repair-missing");
        }
        other => panic!("expected DanglingEndpoint, got {other:?}"),
    }
}

#[test]
fn mixing_snapshots_is_rejected() {
    let pages = vec![
        page("populated/export-page-01.json"),
        page("retry/delta-after-checkpoint.json"),
    ];
    assert!(matches!(
        normalize(&WireBatch::new(&pages)),
        Err(NormalizeError::InconsistentSnapshot)
    ));
}

#[test]
fn local_ids_are_deterministic_and_revision_scoped() {
    let pages = populated_pages();
    let a = normalize(&WireBatch::new(&pages)).unwrap();
    let b = normalize(&WireBatch::new(&pages)).unwrap();
    assert_eq!(a, b);
    // Revisions of one source record are distinct local IDs.
    let ids: Vec<_> = nodes_of(&a, "finding-a").iter().map(|n| &n.id).collect();
    assert_ne!(ids[0], ids[1]);
}

/// Minimal valid single-page batch: one run, one failed repair, one passed
/// check bound to the repair's result head, one targeted verification link.
fn synthetic_batch() -> ExportPage {
    let rev = |id: &str| RevisionRef {
        source_id: id.into(),
        revision: "r1".into(),
    };
    let make = |seq: u64, source_id: &str, kind: RecordKind, data: RecordData| {
        let body = RecordBody {
            record_kind: kind,
            source_id: source_id.into(),
            revision: "r1".into(),
            revision_seq: 1,
            work_id: "work-m".into(),
            assertion: Assertion::Observed,
            source_refs: vec![protocol::SourceRef {
                artifact_id: "obs".into(),
                sha256: "0".repeat(64),
                locator: protocol::Locator::JsonPointer {
                    pointer: format!("/{source_id}/r1"),
                },
            }],
            data,
        };
        let body_json = format!("{}\n", serde_json::to_string(&body).unwrap());
        Record {
            source_id: source_id.into(),
            revision: "r1".into(),
            revision_seq: 1,
            change_seq: seq,
            body_sha256: sha256(body_json.as_bytes()),
            body_json,
        }
    };
    let entity = |seq, id, payload| {
        make(
            seq,
            id,
            RecordKind::Entity,
            RecordData::Entity { entity: payload },
        )
    };
    ExportPage {
        protocol_version: ProtocolVersion::V1,
        installation_id: "inst".into(),
        store_epoch: "epoch".into(),
        snapshot_id: "snap".into(),
        snapshot_seq: 1,
        retained_from_seq: 1,
        after_seq: None,
        entities: vec![
            entity(
                1,
                "exec-m",
                EntityPayload::Execution {
                    execution_id: "exec-m".into(),
                    work: rev("work-m"),
                    state: State::Failed,
                    outcome: None,
                    base_head: None,
                    result_head: Some("h1".into()),
                    started_at: None,
                    finished_at: None,
                },
            ),
            entity(
                2,
                "repair-m",
                EntityPayload::RepairAttempt {
                    attempt_id: "repair-m".into(),
                    execution: rev("exec-m"),
                    round: None,
                    target_head: Some("h0".into()),
                    result_head: Some("h1".into()),
                    state: State::Failed,
                    sequence: Some(1),
                },
            ),
            entity(
                3,
                "check-m",
                EntityPayload::Verification {
                    check_id: "check-m".into(),
                    name: "synthetic check".into(),
                    tested_head: Some("h1".into()),
                    state: State::Passed,
                    scope: VerificationScope::Targeted,
                    exit_code: Some(0),
                },
            ),
        ],
        links: vec![make(
            4,
            "tests-m",
            RecordKind::Link,
            RecordData::Link {
                relation: Relation::VerificationTestsRepair,
                from: rev("check-m"),
                to: rev("repair-m"),
            },
        )],
        artifacts: vec![],
        gaps: vec![],
        next_cursor: None,
        checkpoint: Some("done".into()),
    }
}

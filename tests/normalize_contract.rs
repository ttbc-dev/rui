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
    AssertionKind, CoverageCode, CoverageScope, Edge, EdgeKind, EdgeState, EvidenceBatch,
    EvidenceClass, Node, NodeData, RemediationStatus,
};
use rui::protocol::{
    self, Assertion, EntityPayload, EntityType, ExportPage, Gap, GapCode, GapScope,
    ProtocolVersion, Record, RecordBody, RecordData, RecordKind, Relation, RevisionRef, State,
    VerificationScope,
};
use rui::sync::{NormalizeError, StoredIndex, WireBatch, normalize};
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

    // 15 node revisions: 14 typed entities plus the finding-b r2 tombstone
    // as a retracted node; work, invocations and rounds fold into runs.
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

    // Edge IDs must be unique even when one source link fans out into
    // several domain edges (e.g. VALIDATES + HAS_VERIFICATION).
    let ids: std::collections::BTreeSet<_> = batch.edges.iter().map(|e| &e.id).collect();
    assert_eq!(ids.len(), batch.edges.len(), "duplicate edge IDs");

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
fn every_edge_traces_to_an_emitted_link_record() {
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

/// Remove every declared Artifact gap, leaving only the descriptors that
/// name the same absent artifacts.
fn without_artifact_gaps(page: &mut ExportPage) {
    page.gaps
        .retain(|g| !matches!(&g.scope, GapScope::Artifact { .. }));
}

fn artifact_coverage<'a>(
    batch: &'a EvidenceBatch,
    artifact_id: &str,
) -> Vec<&'a rui::model::Coverage> {
    batch
        .coverage
        .iter()
        .filter(|c| {
            c.class == rui::model::EvidenceClass::Artifact
                && matches!(
                    &c.scope,
                    CoverageScope::Artifact { artifact_id: id, .. } if id == artifact_id
                )
        })
        .collect()
}

#[test]
fn unavailable_descriptor_without_a_gap_is_artifact_coverage() {
    // RM-9/source-contract: a descriptor declaring `unavailable` is
    // itself a committed absence, even when the page carries no matching
    // Artifact gap. The known-absent fact must not be lost.
    let mut pages = populated_pages();
    without_artifact_gaps(&mut pages[1]);
    assert!(
        pages[1]
            .gaps
            .iter()
            .all(|g| !matches!(&g.scope, GapScope::Artifact { .. }))
    );
    let batch = normalize(&WireBatch::new(&pages)).unwrap();

    let rows = artifact_coverage(&batch, "raw-log");
    assert_eq!(rows.len(), 1, "coverage: {:?}", batch.coverage);
    assert_eq!(rows[0].code, CoverageCode::SourceUnavailable);
    match &rows[0].scope {
        CoverageScope::Artifact { sha256, .. } => {
            assert_eq!(
                sha256.as_str(),
                "ac62af9a80de85abbb129f2e33caf0bade28f758f94e746e3d15e4ae4d88f174"
            );
        }
        other => panic!("expected Artifact scope, got {other:?}"),
    }
    assert!(!rows[0].reason.is_empty());
    // No node/edge invents the artifact's contents.
    assert!(batch.nodes.iter().all(|n| {
        n.provenance
            .source_refs
            .iter()
            .all(|r| r.artifact_id != "raw-log")
    }));
}

#[test]
fn retention_expired_descriptor_without_a_gap_is_retention_coverage() {
    // The retention variant maps to RetentionExpired, still Artifact class.
    let mut pages = populated_pages();
    without_artifact_gaps(&mut pages[1]);
    pages[1].artifacts[0].availability = protocol::Availability::RetentionExpired;
    let batch = normalize(&WireBatch::new(&pages)).unwrap();

    let rows = artifact_coverage(&batch, "raw-log");
    assert_eq!(rows.len(), 1, "coverage: {:?}", batch.coverage);
    assert_eq!(rows[0].code, CoverageCode::RetentionExpired);
    assert_eq!(rows[0].class, rui::model::EvidenceClass::Artifact);
}

#[test]
fn available_descriptor_without_a_gap_yields_no_artifact_coverage() {
    // The available `observations` descriptor is fetched in P3; declaring
    // it available is not an absence and normalize must not invent one.
    let pages = populated_pages();
    let batch = normalize(&WireBatch::new(&pages)).unwrap();
    assert!(
        artifact_coverage(&batch, "observations").is_empty(),
        "an available descriptor is not coverage: {:?}",
        batch.coverage
    );
}

#[test]
fn no_artifacts_and_no_gaps_yields_zero_artifact_coverage() {
    // Unknown is not absence: with neither descriptor nor gap the mapping
    // records nothing about artifacts.
    let batch = normalize(&WireBatch::new(&[synthetic_batch()])).unwrap();
    assert!(
        batch
            .coverage
            .iter()
            .all(|c| c.class != rui::model::EvidenceClass::Artifact)
    );
}

#[test]
fn descriptor_with_a_matching_gap_still_emits_its_own_row() {
    // #48: the descriptor's state-carrying row commits unconditionally —
    // the declared Artifact gap is a second fact (its own code and
    // reason), not a substitute for the descriptor's record.
    let pages = populated_pages();
    let batch = normalize(&WireBatch::new(&pages)).unwrap();
    let rows = artifact_coverage(&batch, "raw-log");
    assert_eq!(rows.len(), 2, "coverage: {:?}", batch.coverage);
    assert!(
        rows.iter()
            .any(|c| c.reason == "Raw log artifact is unavailable from the source."),
        "the declared gap row is preserved: {:?}",
        batch.coverage
    );
    assert!(
        rows.iter()
            .any(|c| c.code == CoverageCode::SourceUnavailable
                && c.reason.contains("raw-log")
                && c.reason.contains("unavailable")
                && c.reason != "Raw log artifact is unavailable from the source."),
        "the descriptor's own state-carrying row commits: {:?}",
        batch.coverage
    );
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

fn rev(source_id: &str, revision: &str) -> RevisionRef {
    RevisionRef {
        source_id: source_id.into(),
        revision: revision.into(),
    }
}

/// A record with an explicit revision, for multi-revision synthetic cases.
fn record(
    seq: u64,
    work_id: &str,
    source_id: &str,
    revision: &str,
    revision_seq: u64,
    kind: RecordKind,
    data: RecordData,
) -> Record {
    let body = RecordBody {
        record_kind: kind,
        source_id: source_id.into(),
        revision: revision.into(),
        revision_seq,
        work_id: work_id.into(),
        assertion: Assertion::Observed,
        source_refs: vec![protocol::SourceRef {
            artifact_id: "obs".into(),
            sha256: "0".repeat(64),
            locator: protocol::Locator::JsonPointer {
                pointer: format!("/{source_id}/{revision}"),
            },
        }],
        data,
    };
    let body_json = format!("{}\n", serde_json::to_string(&body).unwrap());
    Record {
        source_id: source_id.into(),
        revision: revision.into(),
        revision_seq,
        change_seq: seq,
        body_sha256: sha256(body_json.as_bytes()),
        body_json,
    }
}

fn revision_gap(source_id: &str, revision: &str) -> Gap {
    Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: rev(source_id, revision),
        },
        evidence_class: protocol::EvidenceClass::Body,
        reason: "test gap".into(),
    }
}

#[test]
fn unconfirmed_head_binding_records_coverage() {
    let mut page = synthetic_batch();
    // The check passed but tested a different head than the repair produced.
    let check = page
        .entities
        .iter_mut()
        .find(|r| r.source_id == "check-m")
        .unwrap();
    check.body_json = check
        .body_json
        .replace(r#""tested_head":"h1""#, r#""tested_head":"h-other""#);
    check.body_sha256 = sha256(check.body_json.as_bytes());
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    // VALIDATES stays unconfirmed, but the source-asserted
    // Run→Verification hop is independent of the head binding and is
    // still emitted; the link's coverage explains the missing VALIDATES.
    assert!(batch.edges.iter().all(|e| e.kind != EdgeKind::Validates));
    assert_eq!(
        batch
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::HasVerification)
            .count(),
        1
    );
    assert!(batch.coverage.iter().any(|c| {
        c.code == CoverageCode::UnconfirmedHeadBinding
            && matches!(
                &c.scope,
                CoverageScope::Revision { source_id, .. } if source_id.as_str() == "tests-m"
            )
    }));
}

#[test]
fn gap_coverage_does_not_mask_a_dangling_endpoint() {
    let mut page = synthetic_batch();
    // `from` resolves only through a declared gap; `to` is undeclared —
    // the gap must not mask the dangling endpoint.
    page.gaps.push(revision_gap("check-x", "r1"));
    let link = page.links.first_mut().unwrap();
    link.body_json = link
        .body_json
        .replace(r#""source_id":"check-m""#, r#""source_id":"check-x""#)
        .replace(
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
fn non_node_endpoint_is_rejected() {
    let mut page = synthetic_batch();
    // Invocations are emitted records but fold into their run: pointing a
    // link at one is invalid, not silently absorbed.
    page.entities.push(record(
        5,
        "work-m",
        "invoke-m",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Invocation {
                invocation_id: "invoke-m".into(),
                execution: rev("exec-m", "r1"),
                process_attempt_id: "p-1".into(),
                state: State::Passed,
            },
        },
    ));
    let link = page.links.first_mut().unwrap();
    link.body_json = link
        .body_json
        .replace(r#""source_id":"repair-m""#, r#""source_id":"invoke-m""#);
    link.body_sha256 = sha256(link.body_json.as_bytes());
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::NonNodeEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "invoke-m");
        }
        other => panic!("expected NonNodeEndpoint, got {other:?}"),
    }
}

#[test]
fn retracted_revision_resolves_as_endpoint() {
    let mut page = synthetic_batch();
    // finding-t r2 is tombstoned; a link may still point at that revision
    // and resolve to the retracted node.
    page.entities.push(record(
        5,
        "work-m",
        "finding-t",
        "r2",
        2,
        RecordKind::Entity,
        RecordData::EntityTombstone {
            entity_type: EntityType::FindingOccurrence,
            reason: "superseded".into(),
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "addr-t",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RepairAddressesFinding,
            from: rev("repair-m", "r1"),
            to: rev("finding-t", "r2"),
        },
    ));
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    let edge = batch
        .edges
        .iter()
        .find(|e| e.kind == EdgeKind::Addresses)
        .expect("edge to the retracted node");
    let target = batch
        .nodes
        .iter()
        .find(|n| n.id == edge.to)
        .expect("endpoint node exists");
    assert!(matches!(target.data, NodeData::Retracted { .. }));
}

#[test]
fn non_node_tombstone_is_not_a_domain_node() {
    let mut page = synthetic_batch();
    // A tombstone of a non-node kind (invocation) must not surface as a
    // retracted node, and a link pointing at it is a non-node endpoint.
    page.entities.push(record(
        5,
        "work-m",
        "gone-i",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::EntityTombstone {
            entity_type: EntityType::Invocation,
            reason: "superseded".into(),
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "addr-i",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RepairAddressesFinding,
            from: rev("repair-m", "r1"),
            to: rev("gone-i", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::NonNodeEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "gone-i");
        }
        other => panic!("expected NonNodeEndpoint, got {other:?}"),
    }
}

#[test]
fn containment_link_endpoints_are_checked() {
    let mut page = synthetic_batch();
    // Containment relations emit no edge, but an undeclared endpoint is
    // still a dangling reference.
    page.links.push(record(
        5,
        "work-m",
        "contain-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::ExecutionHasInvocation,
            from: rev("exec-m", "r1"),
            to: rev("invoke-missing", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::DanglingEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "invoke-missing");
        }
        other => panic!("expected DanglingEndpoint, got {other:?}"),
    }
}

#[test]
fn unplaceable_relations_become_coverage() {
    let mut page = synthetic_batch();
    // An invocation whose execution is declared absent is coverage, not an
    // error and not a fabricated run.
    page.gaps.push(revision_gap("exec-x", "r1"));
    page.entities.push(record(
        5,
        "work-m",
        "invoke-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Invocation {
                invocation_id: "invoke-x".into(),
                execution: rev("exec-x", "r1"),
                process_attempt_id: "p-x".into(),
                state: State::Passed,
            },
        },
    ));
    // A work revision emitted without any exported execution: the
    // WorkHasRequirement relation cannot be placed on a run.
    page.entities.push(record(
        6,
        "work-x",
        "work-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Work {
                work_id: "work-x".into(),
                version: 1,
                intent: None,
                requirements: vec![],
                constraints: vec![],
                dispatch_source: None,
            },
        },
    ));
    page.entities.push(record(
        7,
        "work-x",
        "req-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Requirement {
                requirement_id: "req-x".into(),
                text: None,
                category: None,
                provenance: protocol::Provenance::Dispatch,
                source_revision: None,
            },
        },
    ));
    page.links.push(record(
        8,
        "work-x",
        "work-req-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::WorkHasRequirement,
            from: rev("work-x", "r1"),
            to: rev("req-x", "r1"),
        },
    ));
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    let unplaceable: Vec<_> = batch
        .coverage
        .iter()
        .filter(|c| c.code == CoverageCode::UnplaceableRelation)
        .collect();
    // Three: the invocation's gap-declared container, the run's unemitted
    // work reference, and the work relation with no exported executions.
    assert_eq!(unplaceable.len(), 3, "coverage: {:?}", batch.coverage);
    assert!(unplaceable.iter().any(|c| matches!(
        &c.scope,
        CoverageScope::Revision { source_id, .. } if source_id.as_str() == "invoke-x"
    )));
    assert!(unplaceable.iter().any(|c| matches!(
        &c.scope,
        CoverageScope::Revision { source_id, .. } if source_id.as_str() == "work-req-x"
    )));
}

#[test]
fn work_fanout_does_not_mask_a_dangling_endpoint() {
    // (a) An emitted work with no exported runs must not mask a dangling
    // `to` endpoint: UnplaceableRelation is coverage, not a mask.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-x",
        "work-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Work {
                work_id: "work-x".into(),
                version: 1,
                intent: None,
                requirements: vec![],
                constraints: vec![],
                dispatch_source: None,
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "work-req-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::WorkHasRequirement,
            from: rev("work-x", "r1"),
            to: rev("req-missing", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::DanglingEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "req-missing");
        }
        other => panic!("expected DanglingEndpoint, got {other:?}"),
    }

    // (b) A work that is only declared absent must not mask a dangling
    // `to` either.
    let mut page = synthetic_batch();
    page.gaps.push(revision_gap("work-x", "r1"));
    page.links.push(record(
        5,
        "work-m",
        "work-req-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::WorkHasRequirement,
            from: rev("work-x", "r1"),
            to: rev("req-missing", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::DanglingEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "req-missing");
        }
        other => panic!("expected DanglingEndpoint, got {other:?}"),
    }
}

#[test]
fn from_side_non_node_endpoint_is_rejected() {
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "invoke-m",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Invocation {
                invocation_id: "invoke-m".into(),
                execution: rev("exec-m", "r1"),
                process_attempt_id: "p-1".into(),
                state: State::Passed,
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "addr-i",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RepairAddressesFinding,
            from: rev("invoke-m", "r1"),
            to: rev("repair-m", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::NonNodeEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "invoke-m");
        }
        other => panic!("expected NonNodeEndpoint, got {other:?}"),
    }
}

#[test]
fn containment_from_endpoint_is_checked() {
    let mut page = synthetic_batch();
    page.links.push(record(
        5,
        "work-m",
        "contain-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::ExecutionHasRound,
            from: rev("exec-missing", "r1"),
            to: rev("round-x", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::DanglingEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "exec-missing");
        }
        other => panic!("expected DanglingEndpoint, got {other:?}"),
    }
}

#[test]
fn round_container_dangling_reports_the_execution() {
    let mut page = synthetic_batch();
    // The round is emitted but its execution is undeclared: the error must
    // name the execution ref that failed, not the round.
    page.entities.push(record(
        5,
        "work-m",
        "round-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::ReviewRound {
                round_id: "round-x".into(),
                execution: rev("exec-missing", "r1"),
                change_id: "chg-x".into(),
                reviewed_head: None,
                completeness: protocol::Completeness::Complete,
                observation_id: None,
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "round-link",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RoundHasFinding,
            from: rev("round-x", "r1"),
            to: rev("repair-m", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::DanglingEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "exec-missing");
        }
        other => panic!("expected DanglingEndpoint, got {other:?}"),
    }
}

#[test]
fn round_link_from_unemitted_round_reports_the_round() {
    let mut page = synthetic_batch();
    // The round itself is neither emitted nor declared: the error names
    // the round ref (there is no execution field to resolve through).
    page.links.push(record(
        5,
        "work-m",
        "round-link",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RoundHasFinding,
            from: rev("round-x", "r1"),
            to: rev("repair-m", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::DanglingEndpoint { record, endpoint }) => {
            assert_eq!(record.source_id.as_str(), "round-link");
            assert_eq!(endpoint.source_id.as_str(), "round-x");
        }
        other => panic!("expected DanglingEndpoint, got {other:?}"),
    }
}

#[test]
fn round_link_from_non_node_is_rejected() {
    let mut page = synthetic_batch();
    // An emitted invocation used as a round-scoped `from` resolves to a
    // non-node: invalid, not silently covered.
    page.entities.push(record(
        5,
        "work-m",
        "invoke-m",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Invocation {
                invocation_id: "invoke-m".into(),
                execution: rev("exec-m", "r1"),
                process_attempt_id: "p-1".into(),
                state: State::Passed,
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "round-link",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RoundHasFinding,
            from: rev("invoke-m", "r1"),
            to: rev("repair-m", "r1"),
        },
    ));
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::NonNodeEndpoint { endpoint, .. }) => {
            assert_eq!(endpoint.source_id.as_str(), "invoke-m");
        }
        other => panic!("expected NonNodeEndpoint, got {other:?}"),
    }
}

#[test]
fn invocation_container_non_node_is_rejected() {
    let mut page = synthetic_batch();
    // invoke-a's execution field points at another invocation — emitted
    // but not a run node.
    for (seq, id, exec) in [(5, "invoke-a", "exec-m"), (6, "invoke-b", "invoke-a")] {
        page.entities.push(record(
            seq,
            "work-m",
            id,
            "r1",
            1,
            RecordKind::Entity,
            RecordData::Entity {
                entity: EntityPayload::Invocation {
                    invocation_id: id.into(),
                    execution: rev(exec, "r1"),
                    process_attempt_id: "p".into(),
                    state: State::Passed,
                },
            },
        ));
    }
    match normalize(&WireBatch::new(&[page])) {
        Err(NormalizeError::NonNodeEndpoint { record, endpoint }) => {
            assert_eq!(record.source_id.as_str(), "invoke-b");
            assert_eq!(endpoint.source_id.as_str(), "invoke-a");
        }
        other => panic!("expected NonNodeEndpoint, got {other:?}"),
    }
}

#[test]
fn container_resolving_to_non_run_node_is_coverage() {
    let mut page = synthetic_batch();
    // req-m is an emitted node (a requirement) but not a run: pointing an
    // invocation's execution at it is coverage, not silent data loss.
    page.entities.push(record(
        5,
        "work-m",
        "req-m",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Requirement {
                requirement_id: "req-m".into(),
                text: None,
                category: None,
                provenance: protocol::Provenance::Dispatch,
                source_revision: None,
            },
        },
    ));
    page.entities.push(record(
        6,
        "work-m",
        "invoke-b",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Invocation {
                invocation_id: "invoke-b".into(),
                execution: rev("req-m", "r1"),
                process_attempt_id: "p".into(),
                state: State::Passed,
            },
        },
    ));
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    assert!(batch.coverage.iter().any(|c| {
        c.code == CoverageCode::UnplaceableRelation
            && matches!(
                &c.scope,
                CoverageScope::Revision { source_id, .. } if source_id.as_str() == "invoke-b"
            )
    }));
}

#[test]
fn work_relation_from_non_work_is_coverage() {
    let mut page = synthetic_batch();
    // `from` is an emitted remediation — not a work revision: coverage
    // with an accurate reason, not a hard error and not silent.
    page.entities.push(record(
        5,
        "work-m",
        "req-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Requirement {
                requirement_id: "req-x".into(),
                text: None,
                category: None,
                provenance: protocol::Provenance::Dispatch,
                source_revision: None,
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "work-req-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::WorkHasRequirement,
            from: rev("repair-m", "r1"),
            to: rev("req-x", "r1"),
        },
    ));
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    let c = batch
        .coverage
        .iter()
        .find(|c| {
            c.code == CoverageCode::UnplaceableRelation
                && matches!(
                    &c.scope,
                    CoverageScope::Revision { source_id, .. } if source_id.as_str() == "work-req-x"
                )
        })
        .expect("unplaceable coverage for the malformed relation");
    assert!(c.reason.contains("not a work revision"));
    assert!(batch.edges.iter().all(|e| e.kind != EdgeKind::Addresses));
}

#[test]
fn snapshot_id_mismatch_is_rejected() {
    let a = synthetic_batch();
    let mut b = synthetic_batch();
    b.snapshot_id = "snap-other".into();
    assert!(matches!(
        normalize(&WireBatch::new(&[a, b])),
        Err(NormalizeError::InconsistentSnapshot)
    ));
}

#[test]
fn normalize_error_is_a_std_error() {
    let err = NormalizeError::EmptyBatch;
    let display = err.to_string();
    assert!(!display.is_empty());
    let _: &dyn std::error::Error = &err;
}

fn stored_identity(source_id: &str, revision: &str) -> rui::model::SourceIdentity {
    rui::model::SourceIdentity {
        installation: rui::model::InstallationId("inst".into()),
        epoch: rui::model::StoreEpoch("epoch".into()),
        source_id: rui::model::SourceId(source_id.into()),
        revision: rui::model::Revision(revision.into()),
        revision_seq: 1,
    }
}

/// A delta-style page whose ExecutionHasRepair link endpoints live in
/// retained history rather than the page itself.
fn delta_page() -> ExportPage {
    let mut page = synthetic_batch();
    page.entities.clear();
    page.links = vec![record(
        1,
        "work-m",
        "exec-repair-s",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::ExecutionHasRepair,
            from: rev("exec-stored", "r1"),
            to: rev("repair-stored", "r1"),
        },
    )];
    page
}

#[test]
fn stored_node_revisions_resolve_link_endpoints() {
    // A delta page whose link endpoints live in retained history resolves
    // against the stored index instead of dangling (plan §7). The emitted
    // edge references the already-stored node IDs.
    let exec_id = stored_identity("exec-stored", "r1").node_id();
    let repair_id = stored_identity("repair-stored", "r1").node_id();
    let mut index = StoredIndex::default();
    index
        .nodes
        .insert(("exec-stored".into(), "r1".into()), exec_id.clone());
    index
        .nodes
        .insert(("repair-stored".into(), "r1".into()), repair_id.clone());

    let batch = normalize(&WireBatch::new(&[delta_page()]).stored(&index)).unwrap();
    let edges = edges_of(&batch, "exec-repair-s");
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, EdgeKind::HasRemediation);
    assert_eq!(edges[0].from, exec_id);
    assert_eq!(edges[0].to, repair_id);
}

#[test]
fn unstored_delta_endpoints_remain_dangling() {
    // Without a stored index the same delta link is undeclared dangling.
    assert!(matches!(
        normalize(&WireBatch::new(&[delta_page()])),
        Err(NormalizeError::DanglingEndpoint { .. })
    ));
}

#[test]
fn stored_non_node_endpoint_is_rejected() {
    // A revision the store holds that is not a node still reports
    // NonNodeEndpoint — a link cannot target a stored work or link.
    let mut page = synthetic_batch();
    page.links.push(record(
        5,
        "work-m",
        "exec-work-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::ExecutionHasRepair,
            from: rev("exec-m", "r1"),
            to: rev("work-stored", "r1"),
        },
    ));
    let mut index = StoredIndex::default();
    index.non_nodes.insert(("work-stored".into(), "r1".into()));
    assert!(matches!(
        normalize(&WireBatch::new(&[page]).stored(&index)),
        Err(NormalizeError::NonNodeEndpoint { .. })
    ));
}

#[test]
fn stored_container_cannot_receive_attachments() {
    // An invocation whose execution lives in stored history cannot be
    // folded into a run node of this batch — it is coverage, not a drop.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "invoke-s",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Invocation {
                invocation_id: "invoke-s".into(),
                execution: rev("exec-stored", "r1"),
                process_attempt_id: "invoke-s".into(),
                state: State::Passed,
            },
        },
    ));
    let mut index = StoredIndex::default();
    index.nodes.insert(
        ("exec-stored".into(), "r1".into()),
        stored_identity("exec-stored", "r1").node_id(),
    );
    let batch = normalize(&WireBatch::new(&[page]).stored(&index)).unwrap();
    let c = batch
        .coverage
        .iter()
        .find(|c| {
            c.code == CoverageCode::UnplaceableRelation
                && matches!(
                    &c.scope,
                    CoverageScope::Revision { source_id, .. } if source_id.as_str() == "invoke-s"
                )
        })
        .expect("coverage for the stored-container invocation");
    assert!(c.reason.contains("stored history"));
}

#[test]
fn wrong_kind_link_endpoint_is_rejected() {
    // A link asserting exec→finding as execution_has_repair: the `to`
    // node is a finding, not a remediation — wrong kind, not silently
    // emitted as an ill-typed edge.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "finding-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::FindingOccurrence {
                occurrence_id: "finding-x".into(),
                source_finding_key: "key-x".into(),
                round: rev("round-x", "r1"),
                reviewed_head: None,
                body: None,
                disposition: protocol::Disposition::Open,
                category: None,
                invariants: vec![],
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "exec-finding-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::ExecutionHasRepair,
            from: rev("exec-m", "r1"),
            to: rev("finding-x", "r1"),
        },
    ));
    let err = normalize(&WireBatch::new(&[page])).unwrap_err();
    match err {
        NormalizeError::WrongKindEndpoint { record, endpoint } => {
            assert_eq!(record.source_id.as_str(), "exec-finding-x");
            assert_eq!(endpoint.source_id.as_str(), "finding-x");
        }
        other => panic!("expected WrongKindEndpoint, got {other:?}"),
    }
}

#[test]
fn round_container_to_non_run_node_is_rejected() {
    // The round's execution resolves to an emitted requirement node — a
    // node, but not a run. The error names the execution ref that
    // resolved wrong, not the round.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "req-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Requirement {
                requirement_id: "req-x".into(),
                text: None,
                category: None,
                provenance: protocol::Provenance::Dispatch,
                source_revision: None,
            },
        },
    ));
    page.entities.push(record(
        6,
        "work-m",
        "round-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::ReviewRound {
                round_id: "round-x".into(),
                execution: rev("req-x", "r1"),
                change_id: "chg-x".into(),
                reviewed_head: None,
                completeness: protocol::Completeness::Complete,
                observation_id: None,
            },
        },
    ));
    page.entities.push(record(
        7,
        "work-m",
        "finding-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::FindingOccurrence {
                occurrence_id: "finding-x".into(),
                source_finding_key: "key-x".into(),
                round: rev("round-x", "r1"),
                reviewed_head: None,
                body: None,
                disposition: protocol::Disposition::Open,
                category: None,
                invariants: vec![],
            },
        },
    ));
    page.links.push(record(
        8,
        "work-m",
        "round-finding-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RoundHasFinding,
            from: rev("round-x", "r1"),
            to: rev("finding-x", "r1"),
        },
    ));
    let err = normalize(&WireBatch::new(&[page])).unwrap_err();
    match err {
        NormalizeError::WrongKindEndpoint { record, endpoint } => {
            assert_eq!(record.source_id.as_str(), "round-finding-x");
            assert_eq!(endpoint.source_id.as_str(), "req-x");
        }
        other => panic!("expected WrongKindEndpoint, got {other:?}"),
    }
}

#[test]
fn retracted_endpoint_kind_is_enforced() {
    // A tombstone carries the entity's original kind: a link asserting
    // repair→retracted-verification as repair_addresses_finding is a
    // wrong-kind endpoint, not silently accepted.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "check-t",
        "r2",
        2,
        RecordKind::Entity,
        RecordData::EntityTombstone {
            entity_type: EntityType::Verification,
            reason: "superseded".into(),
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "addr-t",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RepairAddressesFinding,
            from: rev("repair-m", "r1"),
            to: rev("check-t", "r2"),
        },
    ));
    let err = normalize(&WireBatch::new(&[page])).unwrap_err();
    match err {
        NormalizeError::WrongKindEndpoint { endpoint, .. } => {
            assert_eq!(endpoint.source_id.as_str(), "check-t");
        }
        other => panic!("expected WrongKindEndpoint, got {other:?}"),
    }
}

#[test]
fn work_relation_to_wrong_kind_is_rejected() {
    // A work_has_requirement link to a finding is malformed even when
    // the work has no runs to fan out to — the wrong-kind check runs
    // before placement, not inside emit.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-x",
        "work-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Work {
                work_id: "work-x".into(),
                version: 1,
                intent: None,
                requirements: vec![],
                constraints: vec![],
                dispatch_source: None,
            },
        },
    ));
    page.entities.push(record(
        6,
        "work-m",
        "finding-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::FindingOccurrence {
                occurrence_id: "finding-x".into(),
                source_finding_key: "key-x".into(),
                round: rev("round-x", "r1"),
                reviewed_head: None,
                body: None,
                disposition: protocol::Disposition::Open,
                category: None,
                invariants: vec![],
            },
        },
    ));
    page.links.push(record(
        7,
        "work-x",
        "work-req-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::WorkHasRequirement,
            from: rev("work-x", "r1"),
            to: rev("finding-x", "r1"),
        },
    ));
    let err = normalize(&WireBatch::new(&[page])).unwrap_err();
    match err {
        NormalizeError::WrongKindEndpoint { endpoint, .. } => {
            assert_eq!(endpoint.source_id.as_str(), "finding-x");
        }
        other => panic!("expected WrongKindEndpoint, got {other:?}"),
    }
}

#[test]
fn stored_work_with_batch_runs_fans_out() {
    // A stored work revision fans out to runs this batch emits for it —
    // stored history must not drop placeable relations as coverage.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-s",
        "req-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Requirement {
                requirement_id: "req-x".into(),
                text: None,
                category: None,
                provenance: protocol::Provenance::Dispatch,
                source_revision: None,
            },
        },
    ));
    // A new execution whose work is the stored revision.
    page.entities.push(record(
        6,
        "work-s",
        "exec-s",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Execution {
                execution_id: "exec-s".into(),
                work: rev("work-s", "r1"),
                state: State::Running,
                outcome: None,
                base_head: None,
                result_head: None,
                started_at: None,
                finished_at: None,
            },
        },
    ));
    page.links.push(record(
        7,
        "work-s",
        "work-req-s",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::WorkHasRequirement,
            from: rev("work-s", "r1"),
            to: rev("req-x", "r1"),
        },
    ));
    let mut index = StoredIndex::default();
    index.non_nodes.insert(("work-s".into(), "r1".into()));
    let batch = normalize(&WireBatch::new(&[page]).stored(&index)).unwrap();
    let edges = edges_of(&batch, "work-req-s");
    assert_eq!(edges.len(), 1, "fan-out edge to the batch-local run");
    assert_eq!(edges[0].kind, EdgeKind::Addresses);
    let run = nodes_of(&batch, "exec-s");
    assert_eq!(edges[0].from, run[0].id);
}

#[test]
fn stored_round_container_is_coverage_not_error() {
    // A delta link from a stored round cannot resolve its execution
    // locally — coverage, not a failed sync. `to` is still validated.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "finding-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::FindingOccurrence {
                occurrence_id: "finding-x".into(),
                source_finding_key: "key-x".into(),
                round: rev("round-s", "r1"),
                reviewed_head: None,
                body: None,
                disposition: protocol::Disposition::Open,
                category: None,
                invariants: vec![],
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "round-finding-s",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::RoundHasFinding,
            from: rev("round-s", "r1"),
            to: rev("finding-x", "r1"),
        },
    ));
    let mut index = StoredIndex::default();
    index.non_nodes.insert(("round-s".into(), "r1".into()));
    let batch = normalize(&WireBatch::new(&[page]).stored(&index)).unwrap();
    let c = batch
        .coverage
        .iter()
        .find(|c| {
            c.code == CoverageCode::UnplaceableRelation
                && matches!(
                    &c.scope,
                    CoverageScope::Revision { source_id, .. } if source_id.as_str() == "round-finding-s"
                )
        })
        .expect("coverage for the stored round container");
    assert!(c.reason.contains("stored history"));
    assert!(edges_of(&batch, "round-finding-s").is_empty());
}

#[test]
fn verification_link_to_wrong_kind_is_rejected() {
    // A verification_tests_repair link to a finding is malformed — the
    // kind check runs before head binding, not after it.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "finding-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::FindingOccurrence {
                occurrence_id: "finding-x".into(),
                source_finding_key: "key-x".into(),
                round: rev("round-x", "r1"),
                reviewed_head: None,
                body: None,
                disposition: protocol::Disposition::Open,
                category: None,
                invariants: vec![],
            },
        },
    ));
    page.links.push(record(
        6,
        "work-m",
        "tests-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::VerificationTestsRepair,
            from: rev("check-m", "r1"),
            to: rev("finding-x", "r1"),
        },
    ));
    let err = normalize(&WireBatch::new(&[page])).unwrap_err();
    match err {
        NormalizeError::WrongKindEndpoint { endpoint, .. } => {
            assert_eq!(endpoint.source_id.as_str(), "finding-x");
        }
        other => panic!("expected WrongKindEndpoint, got {other:?}"),
    }
}

#[test]
fn non_node_tombstones_retire_folded_attributes() {
    // Tombstones of non-node records retire the folded attribute:
    // invocations and rounds are marked retracted on their run, a work
    // tombstone flags run.work_retracted, and a tombstone with nothing
    // to retire is coverage — never silently dropped.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "invoke-m",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Invocation {
                invocation_id: "invoke-m".into(),
                execution: rev("exec-m", "r1"),
                process_attempt_id: "invoke-m".into(),
                state: State::Passed,
            },
        },
    ));
    page.entities.push(record(
        6,
        "work-m",
        "invoke-m",
        "r2",
        2,
        RecordKind::Entity,
        RecordData::EntityTombstone {
            entity_type: EntityType::Invocation,
            reason: "superseded".into(),
        },
    ));
    page.entities.push(record(
        7,
        "work-m",
        "round-m",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::ReviewRound {
                round_id: "round-m".into(),
                execution: rev("exec-m", "r1"),
                change_id: "chg-m".into(),
                reviewed_head: None,
                completeness: protocol::Completeness::Complete,
                observation_id: None,
            },
        },
    ));
    page.entities.push(record(
        8,
        "work-m",
        "round-m",
        "r2",
        2,
        RecordKind::Entity,
        RecordData::EntityTombstone {
            entity_type: EntityType::ReviewRound,
            reason: "superseded".into(),
        },
    ));
    // A work tombstone flags the run's folded work attribute.
    page.entities.push(record(
        9,
        "work-m",
        "work-m",
        "r2",
        2,
        RecordKind::Entity,
        RecordData::EntityTombstone {
            entity_type: EntityType::Work,
            reason: "work withdrawn".into(),
        },
    ));
    // A tombstone for a folded record nothing folded — coverage.
    page.entities.push(record(
        10,
        "work-m",
        "invoke-orphan",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::EntityTombstone {
            entity_type: EntityType::Invocation,
            reason: "orphan".into(),
        },
    ));
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    let run = nodes_of(&batch, "exec-m")
        .into_iter()
        .find_map(|n| match &n.data {
            NodeData::Run(r) => Some(r),
            _ => None,
        })
        .expect("run node");
    assert!(
        run.invocations.iter().all(|i| i.retracted),
        "invocation marked retracted by its tombstone"
    );
    assert!(
        run.rounds.iter().all(|r| r.retracted),
        "round marked retracted by its tombstone"
    );
    assert!(run.work_retracted, "work tombstone flags the run");
    assert!(
        batch.coverage.iter().any(|c| {
            c.code == CoverageCode::UnplaceableRelation
                && matches!(
                    &c.scope,
                    CoverageScope::Revision { source_id, .. } if source_id.as_str() == "invoke-orphan"
                )
        }),
        "orphan tombstone is coverage, not silently dropped"
    );
}

#[test]
fn folded_revisions_carry_revision_seq() {
    // Corrected invocations and rounds fold in as separate revisions;
    // consumers select the current one by revision_seq.
    let mut page = synthetic_batch();
    for (seq, revision) in [(1u64, "r1"), (2, "r2")] {
        page.entities.push(record(
            4 + seq,
            "work-m",
            "invoke-m",
            revision,
            seq,
            RecordKind::Entity,
            RecordData::Entity {
                entity: EntityPayload::Invocation {
                    invocation_id: "invoke-m".into(),
                    execution: rev("exec-m", "r1"),
                    process_attempt_id: "invoke-m".into(),
                    state: State::Passed,
                },
            },
        ));
        page.entities.push(record(
            6 + seq,
            "work-m",
            "round-m",
            revision,
            seq,
            RecordKind::Entity,
            RecordData::Entity {
                entity: EntityPayload::ReviewRound {
                    round_id: "round-m".into(),
                    execution: rev("exec-m", "r1"),
                    change_id: "chg-m".into(),
                    reviewed_head: None,
                    completeness: protocol::Completeness::Complete,
                    observation_id: None,
                },
            },
        ));
    }
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    let run = nodes_of(&batch, "exec-m")
        .into_iter()
        .find_map(|n| match &n.data {
            NodeData::Run(r) => Some(r),
            _ => None,
        })
        .expect("run node");
    assert_eq!(run.invocations.len(), 2);
    assert_eq!(
        run.invocations
            .iter()
            .map(|i| i.revision_seq)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(
        run.rounds
            .iter()
            .map(|r| r.revision_seq)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    let current = run
        .invocations
        .iter()
        .max_by_key(|i| i.revision_seq)
        .unwrap();
    assert_eq!(current.source.revision.as_str(), "r2");
}

#[test]
fn dangling_embedded_refs_become_coverage() {
    // An embedded payload reference that resolves to nothing is provenance
    // coverage, not a hard error and not silently unchecked.
    let batch = normalize(&WireBatch::new(&[synthetic_batch()])).unwrap();
    let c = batch
        .coverage
        .iter()
        .find(|c| {
            c.code == CoverageCode::UnplaceableRelation
                && matches!(
                    &c.scope,
                    CoverageScope::Revision { source_id, .. } if source_id.as_str() == "exec-m"
                )
        })
        .expect("coverage for the run's unverifiable work reference");
    assert!(c.reason.contains("execution.work"));
    assert!(c.reason.contains("work-m/r1"));
}

#[test]
fn declared_or_stored_embedded_ref_is_not_coverage() {
    // A gap-declared work reference stays coverage-free on the embedded
    // side: the declared gap is already recorded as coverage.
    let mut page = synthetic_batch();
    page.gaps.push(revision_gap("work-m", "r1"));
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    assert!(
        !batch.coverage.iter().any(|c| {
            c.code == CoverageCode::UnplaceableRelation
                && matches!(
                    &c.scope,
                    CoverageScope::Revision { source_id, .. } if source_id.as_str() == "exec-m"
                )
        }),
        "declared work ref must not double-report: {:?}",
        batch.coverage
    );

    // A stored work revision is likewise not coverage.
    let mut index = StoredIndex::default();
    index.non_nodes.insert(("work-m".into(), "r1".into()));
    let page = synthetic_batch();
    let batch = normalize(&WireBatch::new(&[page]).stored(&index)).unwrap();
    assert!(
        !batch.coverage.iter().any(|c| {
            c.code == CoverageCode::UnplaceableRelation
                && matches!(
                    &c.scope,
                    CoverageScope::Revision { source_id, .. } if source_id.as_str() == "exec-m"
                )
        }),
        "stored work ref must not be coverage: {:?}",
        batch.coverage
    );
}

#[test]
fn over_declared_gap_on_emitted_record_commits_coverage() {
    // A producer-declared gap naming an emitted revision passes wire
    // validation (#79) and commits as a coverage row: the declaration is
    // a second fact, not a contradiction of the emitted record.
    let mut page = synthetic_batch();
    page.gaps.push(revision_gap("check-m", "r1"));
    page.gaps.push(Gap {
        code: GapCode::NotRecorded,
        scope: GapScope::Revision {
            record: rev("check-m", "r1"),
        },
        evidence_class: protocol::EvidenceClass::Relation,
        reason: "no invariant binding is recorded".into(),
    });
    // Raise the watermark so the synthetic records are wire-plausible:
    // snapshot_seq must cover change_seq 1..4 for validate_page_sequence.
    page.snapshot_seq = 4;
    let req = protocol::ExportRequest {
        protocol_version: ProtocolVersion::V1,
        after: None,
        cursor: None,
        limit: 100,
    };
    assert_eq!(
        protocol::validate_page_sequence(&req, &[page.clone()]),
        Ok(()),
        "over-declared gaps on an emitted revision must pass wire validation"
    );
    let batch = normalize(&WireBatch::new(&[page])).unwrap();
    for class in [EvidenceClass::Body, EvidenceClass::Relation] {
        assert!(
            batch.coverage.iter().any(|c| {
                c.class == class
                    && c.code == CoverageCode::NotRecorded
                    && matches!(
                        &c.scope,
                        CoverageScope::Revision {
                            source_id,
                            revision
                        } if source_id.as_str() == "check-m" && revision.as_str() == "r1"
                    )
            }),
            "missing {class:?} coverage row: {:?}",
            batch.coverage
        );
    }
    // The declared gap does not mask the emitted record: check-m still
    // normalizes to its verification node.
    assert_eq!(nodes_of(&batch, "check-m").len(), 1);
}

#[test]
fn derived_has_verification_rejects_non_run_execution() {
    // The verification link's endpoints are well-formed, but the repair's
    // embedded execution resolves to a requirement node — the derived
    // Run→Verification edge would be ill-typed, so the link is rejected.
    let mut page = synthetic_batch();
    page.entities.push(record(
        5,
        "work-m",
        "req-x",
        "r1",
        1,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::Requirement {
                requirement_id: "req-x".into(),
                text: None,
                category: None,
                provenance: protocol::Provenance::Dispatch,
                source_revision: None,
            },
        },
    ));
    // Repair r2: identical binding data but its execution points at the
    // requirement node instead of a run.
    page.entities.push(record(
        6,
        "work-m",
        "repair-m",
        "r2",
        2,
        RecordKind::Entity,
        RecordData::Entity {
            entity: EntityPayload::RepairAttempt {
                attempt_id: "repair-m".into(),
                execution: rev("req-x", "r1"),
                round: None,
                target_head: Some("h0".into()),
                result_head: Some("h1".into()),
                state: State::Failed,
                sequence: Some(2),
            },
        },
    ));
    page.links.push(record(
        7,
        "work-m",
        "tests-x",
        "r1",
        1,
        RecordKind::Link,
        RecordData::Link {
            relation: Relation::VerificationTestsRepair,
            from: rev("check-m", "r1"),
            to: rev("repair-m", "r2"),
        },
    ));
    let err = normalize(&WireBatch::new(&[page])).unwrap_err();
    match err {
        NormalizeError::WrongKindEndpoint { endpoint, .. } => {
            assert_eq!(endpoint.source_id.as_str(), "req-x");
        }
        other => panic!("expected WrongKindEndpoint, got {other:?}"),
    }
}

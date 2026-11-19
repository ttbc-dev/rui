//! Regenerates the synthetic `rui-evidence/1` fixture corpus under
//! `tests/fixtures/taisan-evidence-v1/`. All content is invented: no real
//! execution history, operator paths, or repository names appear anywhere.
//! Run with `cargo run --example gen_fixtures` from the repository root.

use rui::protocol::*;
use serde_json::{Map, Value, json};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const INSTALLATION: &str = "install-fixture";
const EPOCH: &str = "epoch-fixture";
const WORK: &str = "work-ledger-check";
const RETAINED_FROM: u64 = 3;
const SNAPSHOT_ID: &str = "snapshot-populated";
const SNAPSHOT_SEQ: u64 = 40;
const DELTA_SNAPSHOT: &str = "snapshot-delta";
const DELTA_SEQ: u64 = 45;
const RETRIEVAL_SNAPSHOT: &str = "snapshot-retrieval";
const RETRIEVAL_SEQ: u64 = 60;
const RETRACT_SNAPSHOT: &str = "snapshot-retract";
const RETRACT_SEQ: u64 = 70;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

fn write_pretty(path: &Path, value: &Value) -> String {
    let bytes = format!("{}\n", serde_json::to_string_pretty(value).unwrap()).into_bytes();
    fs::write(path, &bytes).unwrap();
    sha256(&bytes)
}

fn doc(request: Value, envelope: Value) -> Value {
    json!({ "request": request, "envelope": envelope })
}

fn export_request(after: Option<&str>, cursor: Option<&str>) -> Value {
    json!({
        "protocol_version": PROTOCOL,
        "after": after,
        "cursor": cursor,
        "limit": 100,
    })
}

fn accepted_export_envelope(page: &ExportPage, observed: i64) -> Value {
    serde_json::to_value(QueryEnvelope {
        schema_version: SchemaVersion::V1,
        status: QueryStatus::Accepted,
        command: Some(QueryCommand {
            id: None,
            kind: CommandKind::EvidenceExport,
            actor: "rui-fixture".into(),
            idempotency_key: None,
        }),
        work_id: None,
        execution_id: None,
        result: Some(page.clone()),
        reason: None,
        evidence_refs: vec![],
        sources: Some(vec![QuerySource {
            source: "taisan-fixture-source".into(),
            availability: SourceAvailability::Known,
            observed_unix_seconds: Some(observed),
        }]),
        as_of: Some(page.snapshot_seq),
    })
    .unwrap()
}

fn error_envelope(kind: CommandKind, code: ErrorCode, message: &str) -> Value {
    serde_json::to_value(QueryEnvelope::<ExportPage> {
        schema_version: SchemaVersion::V1,
        status: QueryStatus::Error,
        command: Some(QueryCommand {
            id: None,
            kind,
            actor: "rui-fixture".into(),
            idempotency_key: None,
        }),
        work_id: None,
        execution_id: None,
        result: None,
        reason: Some(ProtocolError {
            code,
            message: message.into(),
        }),
        evidence_refs: vec![],
        sources: None,
        as_of: None,
    })
    .unwrap()
}

fn revision_ref(source_id: &str, revision: &str) -> RevisionRef {
    RevisionRef {
        source_id: source_id.into(),
        revision: revision.into(),
    }
}

fn source_refs(artifact_sha: &str, source_id: &str, revision: &str) -> Vec<SourceRef> {
    vec![SourceRef {
        artifact_id: "observations".into(),
        sha256: artifact_sha.into(),
        locator: Locator::JsonPointer {
            pointer: format!("/{source_id}/{revision}"),
        },
    }]
}

/// A source identity plus its revision binding.
type Rev<'a> = (&'a str, &'a str, u64);

fn make_record(
    change_seq: u64,
    rev: Rev,
    record_kind: RecordKind,
    assertion: Assertion,
    artifact_sha: &str,
    data: RecordData,
) -> Record {
    let (source_id, revision, _) = rev;
    make_record_with_refs(
        change_seq,
        rev,
        record_kind,
        assertion,
        source_refs(artifact_sha, source_id, revision),
        data,
    )
}

/// `make_record` with explicit `source_refs` — needed when a record
/// cites an artifact other than the shared `observations` bundle (the
/// wire contract binds a source_ref's sha to its artifact's descriptor).
fn make_record_with_refs(
    change_seq: u64,
    rev: Rev,
    record_kind: RecordKind,
    assertion: Assertion,
    refs: Vec<SourceRef>,
    data: RecordData,
) -> Record {
    let (source_id, revision, revision_seq) = rev;
    let body = RecordBody {
        record_kind,
        source_id: source_id.into(),
        revision: revision.into(),
        revision_seq,
        work_id: WORK.into(),
        assertion,
        source_refs: refs,
        data,
    };
    let body_json = format!("{}\n", serde_json::to_string(&body).unwrap());
    Record {
        source_id: source_id.into(),
        revision: revision.into(),
        revision_seq,
        change_seq,
        body_sha256: sha256(body_json.as_bytes()),
        body_json,
    }
}

fn entity(change_seq: u64, source_id: &str, payload: EntityPayload, artifact_sha: &str) -> Record {
    make_record(
        change_seq,
        (source_id, "r1", 1),
        RecordKind::Entity,
        Assertion::Observed,
        artifact_sha,
        RecordData::Entity { entity: payload },
    )
}

fn entity_rev(
    change_seq: u64,
    rev: Rev,
    assertion: Assertion,
    payload: EntityPayload,
    artifact_sha: &str,
) -> Record {
    make_record(
        change_seq,
        rev,
        RecordKind::Entity,
        assertion,
        artifact_sha,
        RecordData::Entity { entity: payload },
    )
}

fn link(
    change_seq: u64,
    rev: Rev,
    relation: Relation,
    from: (&str, &str),
    to: (&str, &str),
    artifact_sha: &str,
) -> Record {
    make_record(
        change_seq,
        rev,
        RecordKind::Link,
        Assertion::Observed,
        artifact_sha,
        RecordData::Link {
            relation,
            from: revision_ref(from.0, from.1),
            to: revision_ref(to.0, to.1),
        },
    )
}

/// `link` with an explicit assertion — observed is the default; the
/// recall fixture needs human_inference/model_interpretation edges.
fn link_as(
    change_seq: u64,
    rev: Rev,
    relation: Relation,
    from: (&str, &str),
    to: (&str, &str),
    assertion: Assertion,
    artifact_sha: &str,
) -> Record {
    make_record(
        change_seq,
        rev,
        RecordKind::Link,
        assertion,
        artifact_sha,
        RecordData::Link {
            relation,
            from: revision_ref(from.0, from.1),
            to: revision_ref(to.0, to.1),
        },
    )
}

fn sort_records(records: &mut [Record]) {
    records.sort_by(|a, b| {
        (a.change_seq, &a.source_id, &a.revision).cmp(&(b.change_seq, &b.source_id, &b.revision))
    });
}

/// Page metadata: (snapshot_id, snapshot_seq, after_seq).
type Meta<'a> = (&'a str, u64, Option<u64>);
/// Page-end tokens: (next_cursor, checkpoint) — exactly one is set.
type End = (Option<String>, Option<String>);

fn export_page(
    meta: Meta,
    mut entities: Vec<Record>,
    mut links: Vec<Record>,
    artifacts: Vec<ArtifactDescriptor>,
    gaps: Vec<Gap>,
    end: End,
) -> ExportPage {
    let (snapshot_id, snapshot_seq, after_seq) = meta;
    let (next_cursor, checkpoint) = end;
    sort_records(&mut entities);
    sort_records(&mut links);
    ExportPage {
        protocol_version: ProtocolVersion::V1,
        installation_id: INSTALLATION.into(),
        store_epoch: EPOCH.into(),
        snapshot_id: snapshot_id.into(),
        snapshot_seq,
        retained_from_seq: RETAINED_FROM,
        after_seq,
        entities,
        links,
        artifacts,
        gaps,
        next_cursor,
        checkpoint,
    }
}

fn main() {
    let dir = root();
    fs::create_dir_all(dir.join("populated")).unwrap();
    fs::create_dir_all(dir.join("retry")).unwrap();
    fs::create_dir_all(dir.join("errors")).unwrap();
    fs::create_dir_all(dir.join("artifacts")).unwrap();

    let mut cases = Vec::new();
    let mut file_shas: Vec<(String, String)> = Vec::new();

    // The artifact payload every record's source_refs point into.
    let mut observations = Map::new();
    for (source_id, revisions) in [
        ("work", vec!["r1"]),
        ("req-1", vec!["r1"]),
        ("inv-1", vec!["r1"]),
        ("exec-a", vec!["r1"]),
        ("invoke-a", vec!["r1"]),
        ("round-a", vec!["r1"]),
        ("finding-a", vec!["r1", "r2"]),
        ("repair-a", vec!["r1"]),
        ("check-a", vec!["r1"]),
        ("exec-b", vec!["r1"]),
        ("invoke-b", vec!["r1"]),
        ("round-b", vec!["r1"]),
        ("finding-b", vec!["r1", "r2"]),
        ("repair-b", vec!["r1"]),
        ("repair-c", vec!["r1"]),
        ("repair-d", vec!["r1"]),
        ("check-b", vec!["r1"]),
        ("outcome-b", vec!["r1"]),
        ("delta-addresses", vec!["r1"]),
        ("binding-check-a", vec!["r1"]),
        ("binding-check-b", vec!["r1"]),
        ("binding-repair-b", vec!["r1"]),
        ("binding-repair-c", vec!["r1"]),
        ("binding-repair-d", vec!["r1"]),
        ("binding-outcome-b", vec!["r1"]),
        ("link-round-repair-a", vec!["r1"]),
        ("link-round-repair-b", vec!["r1"]),
        ("link-round-repair-c", vec!["r1", "r2"]),
        ("link-work-exec-a", vec!["r1"]),
        ("link-work-exec-b", vec!["r1"]),
        ("link-exec-invoke-a", vec!["r1"]),
        ("link-exec-invoke-b", vec!["r1"]),
        ("link-exec-round-a", vec!["r1"]),
        ("link-exec-round-b", vec!["r1"]),
        ("link-round-finding-a", vec!["r1"]),
        ("link-round-finding-b", vec!["r1"]),
        ("link-exec-repair-a", vec!["r1"]),
        ("link-exec-repair-b", vec!["r1"]),
        ("link-exec-repair-c", vec!["r1"]),
        ("link-exec-repair-d", vec!["r1"]),
        ("link-work-req", vec!["r1"]),
        ("link-work-inv", vec!["r1"]),
        ("binding-finding-inv", vec!["r1"]),
        ("f-plain", vec!["r1"]),
    ] {
        let mut revs = Map::new();
        for revision in revisions {
            revs.insert(
                revision.into(),
                Value::String(format!(
                    "Synthetic retained observation for {source_id} {revision}."
                )),
            );
        }
        observations.insert(source_id.into(), Value::Object(revs));
    }
    let payload_sha = write_pretty(
        &dir.join("artifacts/observations.json"),
        &Value::Object(observations),
    );
    file_shas.push(("artifacts/observations.json".into(), payload_sha.clone()));
    let payload_len = fs::metadata(dir.join("artifacts/observations.json"))
        .unwrap()
        .len();

    let observations_descriptor = ArtifactDescriptor {
        artifact_id: "observations".into(),
        identity: ArtifactIdentity {
            installation_id: INSTALLATION.into(),
            store_epoch: EPOCH.into(),
            source_id: "observation-bundle".into(),
            revision: "r1".into(),
            revision_seq: 1,
        },
        sha256: payload_sha.clone(),
        byte_length: payload_len,
        media_type: "application/json".into(),
        availability: Availability::Available,
    };
    // An artifact the source cannot currently serve; page-level descriptor
    // plus a declared gap, exercising the declared-absent path.
    let raw_log_descriptor = ArtifactDescriptor {
        artifact_id: "raw-log".into(),
        identity: ArtifactIdentity {
            installation_id: INSTALLATION.into(),
            store_epoch: EPOCH.into(),
            source_id: "raw-log-source".into(),
            revision: "r1".into(),
            revision_seq: 1,
        },
        sha256: sha256(b"unavailable raw log placeholder"),
        byte_length: 0,
        media_type: "application/octet-stream".into(),
        availability: Availability::Unavailable,
    };

    let sha = payload_sha.as_str();

    // --- populated export, page 1: earlier work and the failed repair ---
    let entities_1 = vec![
        entity(
            3,
            "work",
            EntityPayload::Work {
                work_id: WORK.into(),
                version: 1,
                intent: Some("Reconcile the synthetic ledger.".into()),
                requirements: vec![revision_ref("req-1", "r1")],
                constraints: vec![revision_ref("inv-1", "r1")],
                dispatch_source: None,
            },
            sha,
        ),
        entity(
            3,
            "req-1",
            EntityPayload::Requirement {
                requirement_id: "req-1".into(),
                text: Some("Keep the ledger consistent.".into()),
                category: None,
                provenance: Provenance::Dispatch,
                source_revision: None,
            },
            sha,
        ),
        entity(
            3,
            "inv-1",
            EntityPayload::Invariant {
                invariant_id: "inv-1".into(),
                text: Some("One entry per ledger event.".into()),
                category: Some("ledger".into()),
                provenance: Provenance::Annotation,
                source_revision: None,
            },
            sha,
        ),
        entity(
            4,
            "exec-a",
            EntityPayload::Execution {
                execution_id: "exec-a".into(),
                work: revision_ref("work", "r1"),
                state: State::Failed,
                outcome: None,
                base_head: Some("head-a0".into()),
                result_head: Some("head-a1".into()),
                started_at: None,
                finished_at: None,
            },
            sha,
        ),
        entity(
            4,
            "invoke-a",
            EntityPayload::Invocation {
                invocation_id: "invoke-a".into(),
                execution: revision_ref("exec-a", "r1"),
                process_attempt_id: "process-a-1".into(),
                state: State::Failed,
            },
            sha,
        ),
        entity(
            5,
            "round-a",
            EntityPayload::ReviewRound {
                round_id: "round-a".into(),
                execution: revision_ref("exec-a", "r1"),
                change_id: "change-a".into(),
                reviewed_head: Some("head-a0".into()),
                completeness: Completeness::Complete,
                observation_id: Some("observation-a".into()),
            },
            sha,
        ),
        entity(
            6,
            "finding-a",
            EntityPayload::FindingOccurrence {
                occurrence_id: "finding-a".into(),
                source_finding_key: "rule-ledger-dup".into(),
                round: revision_ref("round-a", "r1"),
                reviewed_head: Some("head-a0".into()),
                body: Some("Possible duplicate ledger entry.".into()),
                disposition: Disposition::Open,
                category: None,
                invariants: vec![revision_ref("inv-1", "r1")],
            },
            sha,
        ),
        entity(
            7,
            "repair-a",
            EntityPayload::RepairAttempt {
                attempt_id: "repair-a".into(),
                execution: revision_ref("exec-a", "r1"),
                round: Some(revision_ref("round-a", "r1")),
                target_head: Some("head-a0".into()),
                result_head: Some("head-a1".into()),
                state: State::Failed,
                sequence: Some(1),
            },
            sha,
        ),
        entity(
            8,
            "check-a",
            EntityPayload::Verification {
                check_id: "check-a".into(),
                name: "ledger check".into(),
                tested_head: Some("head-a1".into()),
                state: State::Failed,
                scope: VerificationScope::Targeted,
                exit_code: Some(1),
            },
            sha,
        ),
        entity(
            9,
            "exec-b",
            EntityPayload::Execution {
                execution_id: "exec-b".into(),
                work: revision_ref("work", "r1"),
                state: State::Passed,
                outcome: Some(revision_ref("outcome-b", "r1")),
                base_head: Some("head-b0".into()),
                result_head: Some("head-b1".into()),
                started_at: None,
                finished_at: None,
            },
            sha,
        ),
        entity(
            9,
            "invoke-b",
            EntityPayload::Invocation {
                invocation_id: "invoke-b".into(),
                execution: revision_ref("exec-b", "r1"),
                process_attempt_id: "process-b-1".into(),
                state: State::Passed,
            },
            sha,
        ),
        entity(
            10,
            "round-b",
            EntityPayload::ReviewRound {
                round_id: "round-b".into(),
                execution: revision_ref("exec-b", "r1"),
                change_id: "change-b".into(),
                reviewed_head: Some("head-b0".into()),
                completeness: Completeness::Partial,
                observation_id: None,
            },
            sha,
        ),
        entity(
            10,
            "finding-b",
            EntityPayload::FindingOccurrence {
                occurrence_id: "finding-b".into(),
                source_finding_key: "rule-ledger-gap".into(),
                round: revision_ref("round-b", "r1"),
                reviewed_head: Some("head-b0".into()),
                body: None,
                disposition: Disposition::Unknown,
                category: None,
                invariants: vec![],
            },
            sha,
        ),
        entity(
            11,
            "repair-b",
            EntityPayload::RepairAttempt {
                attempt_id: "repair-b".into(),
                execution: revision_ref("exec-b", "r1"),
                round: Some(revision_ref("round-b", "r1")),
                target_head: Some("head-b0".into()),
                result_head: Some("head-b1".into()),
                state: State::Passed,
                sequence: Some(1),
            },
            sha,
        ),
    ];
    // finding-b r1 was reported by the source rather than observed locally.
    let mut entities_1 = entities_1;
    for record in &mut entities_1 {
        if record.source_id == "finding-b" {
            record.body_json = record
                .body_json
                .replace(r#""kind":"observed""#, r#""kind":"source_claim""#);
            record.body_sha256 = sha256(record.body_json.as_bytes());
        }
    }
    let links_1 = vec![
        link(
            4,
            ("link-exec-invoke-a", "r1", 1),
            Relation::ExecutionHasInvocation,
            ("exec-a", "r1"),
            ("invoke-a", "r1"),
            sha,
        ),
        link(
            5,
            ("link-exec-round-a", "r1", 1),
            Relation::ExecutionHasRound,
            ("exec-a", "r1"),
            ("round-a", "r1"),
            sha,
        ),
        link(
            6,
            ("link-round-finding-a", "r1", 1),
            Relation::RoundHasFinding,
            ("round-a", "r1"),
            ("finding-a", "r1"),
            sha,
        ),
        link(
            6,
            ("binding-finding-inv", "r1", 1),
            Relation::FindingViolatesInvariant,
            ("finding-a", "r1"),
            ("inv-1", "r1"),
            sha,
        ),
        link(
            7,
            ("link-exec-repair-a", "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-a", "r1"),
            ("repair-a", "r1"),
            sha,
        ),
        link(
            7,
            ("link-round-repair-a", "r1", 1),
            Relation::RoundHasRepair,
            ("round-a", "r1"),
            ("repair-a", "r1"),
            sha,
        ),
        link(
            8,
            ("binding-check-a", "r1", 1),
            Relation::VerificationTestsRepair,
            ("check-a", "r1"),
            ("repair-a", "r1"),
            sha,
        ),
        link(
            9,
            ("link-work-exec-a", "r1", 1),
            Relation::WorkHasExecution,
            ("work", "r1"),
            ("exec-a", "r1"),
            sha,
        ),
        link(
            9,
            ("link-work-exec-b", "r1", 1),
            Relation::WorkHasExecution,
            ("work", "r1"),
            ("exec-b", "r1"),
            sha,
        ),
        link(
            9,
            ("link-exec-invoke-b", "r1", 1),
            Relation::ExecutionHasInvocation,
            ("exec-b", "r1"),
            ("invoke-b", "r1"),
            sha,
        ),
        link(
            10,
            ("link-exec-round-b", "r1", 1),
            Relation::ExecutionHasRound,
            ("exec-b", "r1"),
            ("round-b", "r1"),
            sha,
        ),
        link(
            10,
            ("link-round-finding-b", "r1", 1),
            Relation::RoundHasFinding,
            ("round-b", "r1"),
            ("finding-b", "r1"),
            sha,
        ),
        link(
            11,
            ("link-exec-repair-b", "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-b", "r1"),
            ("repair-b", "r1"),
            sha,
        ),
        link(
            11,
            ("link-round-repair-b", "r1", 1),
            Relation::RoundHasRepair,
            ("round-b", "r1"),
            ("repair-b", "r1"),
            sha,
        ),
        link(
            11,
            ("link-work-req", "r1", 1),
            Relation::WorkHasRequirement,
            ("work", "r1"),
            ("req-1", "r1"),
            sha,
        ),
        link(
            11,
            ("link-work-inv", "r1", 1),
            Relation::WorkHasInvariant,
            ("work", "r1"),
            ("inv-1", "r1"),
            sha,
        ),
    ];
    let page_1 = export_page(
        (SNAPSHOT_ID, SNAPSHOT_SEQ, None),
        entities_1,
        links_1,
        vec![observations_descriptor.clone()],
        vec![Gap {
            code: GapCode::RetentionExpired,
            scope: GapScope::History {
                before_seq: RETAINED_FROM,
            },
            evidence_class: EvidenceClass::History,
            reason: "History before the retention boundary was purged.".into(),
        }],
        (Some("cursor-page-2".into()), None),
    );

    // --- populated export, page 2: verified repair, correction, tombstone ---
    let entities_2 = vec![
        entity(
            12,
            "check-b",
            EntityPayload::Verification {
                check_id: "check-b".into(),
                name: "ledger check".into(),
                tested_head: Some("head-b1".into()),
                state: State::Passed,
                scope: VerificationScope::Targeted,
                exit_code: Some(0),
            },
            sha,
        ),
        entity(
            13,
            "repair-c",
            EntityPayload::RepairAttempt {
                attempt_id: "repair-c".into(),
                execution: revision_ref("exec-b", "r1"),
                round: None,
                target_head: Some("head-b1".into()),
                result_head: None,
                state: State::Running,
                sequence: Some(2),
            },
            sha,
        ),
        entity(
            14,
            "repair-d",
            EntityPayload::RepairAttempt {
                attempt_id: "repair-d".into(),
                execution: revision_ref("exec-b", "r1"),
                round: None,
                target_head: Some("head-b1".into()),
                result_head: Some("head-b2".into()),
                state: State::Passed,
                sequence: Some(3),
            },
            sha,
        ),
        entity_rev(
            15,
            ("finding-a", "r2", 2),
            Assertion::HumanInference {
                author: "operator-a".into(),
                tool: "taisan-review".into(),
                version: "1.0.0".into(),
                rationale: "Operator reconciled duplicate ledger entries.".into(),
            },
            EntityPayload::FindingOccurrence {
                occurrence_id: "finding-a".into(),
                source_finding_key: "rule-ledger-dup".into(),
                round: revision_ref("round-a", "r1"),
                reviewed_head: Some("head-a0".into()),
                body: Some("Confirmed duplicate ledger entry.".into()),
                disposition: Disposition::Accepted,
                category: Some("ledger".into()),
                invariants: vec![revision_ref("inv-1", "r1")],
            },
            sha,
        ),
        make_record(
            16,
            ("finding-b", "r2", 2),
            RecordKind::Entity,
            Assertion::Observed,
            sha,
            RecordData::EntityTombstone {
                entity_type: EntityType::FindingOccurrence,
                reason: "Duplicate source entry.".into(),
            },
        ),
        entity(
            16,
            "outcome-b",
            EntityPayload::Outcome {
                outcome_id: "outcome-b".into(),
                execution: revision_ref("exec-b", "r1"),
                scope: OutcomeScope::Execution,
                state: State::Passed,
                head: Some("head-b1".into()),
            },
            sha,
        ),
    ];
    // outcome-b asserts a model interpretation of the recorded outcome.
    let mut entities_2 = entities_2;
    for record in &mut entities_2 {
        if record.source_id == "outcome-b" {
            let body: Value = serde_json::from_str(&record.body_json).unwrap();
            let mut body = body;
            body["assertion"] = json!({
                "kind": "model_interpretation",
                "author": "operator-a",
                "tool": "taisan-export",
                "version": "1.0.0",
                "rationale": "Model summarized the recorded execution outcome.",
            });
            record.body_json = format!("{}\n", serde_json::to_string(&body).unwrap());
            record.body_sha256 = sha256(record.body_json.as_bytes());
        }
    }
    let links_2 = vec![
        link(
            12,
            ("binding-check-b", "r1", 1),
            Relation::VerificationTestsRepair,
            ("check-b", "r1"),
            ("repair-b", "r1"),
            sha,
        ),
        link(
            12,
            ("binding-repair-b", "r1", 1),
            Relation::RepairAddressesFinding,
            ("repair-b", "r1"),
            ("finding-a", "r1"),
            sha,
        ),
        link(
            13,
            ("link-exec-repair-c", "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-b", "r1"),
            ("repair-c", "r1"),
            sha,
        ),
        link(
            14,
            ("link-exec-repair-d", "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-b", "r1"),
            ("repair-d", "r1"),
            sha,
        ),
        link(
            15,
            ("binding-repair-d", "r1", 1),
            Relation::RepairAddressesFinding,
            ("repair-d", "r1"),
            ("finding-b", "r1"),
            sha,
        ),
        link(
            16,
            ("binding-outcome-b", "r1", 1),
            Relation::ExecutionHasOutcome,
            ("exec-b", "r1"),
            ("outcome-b", "r1"),
            sha,
        ),
        // The running repair claims to address a finding the source reported
        // but never emitted: this endpoint resolves only through the declared
        // revision gap for finding-c, exercising the gap-resolution path.
        link(
            17,
            ("binding-repair-c", "r1", 1),
            Relation::RepairAddressesFinding,
            ("repair-c", "r1"),
            ("finding-c", "r1"),
            sha,
        ),
        // The source first attributed repair-c to round-b, then withdrew the
        // relation: the tombstone is a successor revision of the link record
        // itself, so selecting current revisions by revision_seq retires it.
        link(
            17,
            ("link-round-repair-c", "r1", 1),
            Relation::RoundHasRepair,
            ("round-b", "r1"),
            ("repair-c", "r1"),
            sha,
        ),
        make_record(
            18,
            ("link-round-repair-c", "r2", 2),
            RecordKind::Link,
            Assertion::Observed,
            sha,
            RecordData::LinkTombstone {
                relation: Relation::RoundHasRepair,
                from: revision_ref("round-b", "r1"),
                to: revision_ref("repair-c", "r1"),
                reason: "Source withdrew the relation.".into(),
            },
        ),
    ];
    let page_2 = export_page(
        (SNAPSHOT_ID, SNAPSHOT_SEQ, None),
        entities_2,
        links_2,
        vec![raw_log_descriptor],
        vec![
            Gap {
                code: GapCode::NotRecorded,
                scope: GapScope::Revision {
                    record: revision_ref("finding-b", "r1"),
                },
                evidence_class: EvidenceClass::Body,
                reason: "Source does not retain finding body text.".into(),
            },
            Gap {
                code: GapCode::NotRecorded,
                scope: GapScope::Revision {
                    record: revision_ref("finding-c", "r1"),
                },
                evidence_class: EvidenceClass::Body,
                reason: "Source reported a finding revision it never emitted.".into(),
            },
            Gap {
                code: GapCode::SourceUnavailable,
                scope: GapScope::Artifact {
                    artifact_id: "raw-log".into(),
                    sha256: sha256(b"unavailable raw log placeholder"),
                },
                evidence_class: EvidenceClass::Artifact,
                reason: "Raw log artifact is unavailable from the source.".into(),
            },
        ],
        (None, Some("checkpoint-populated".into())),
    );

    let page_1_file = write_pretty(
        &dir.join("populated/export-page-01.json"),
        &doc(
            export_request(None, None),
            accepted_export_envelope(&page_1, 1_700_000_000),
        ),
    );
    let page_2_file = write_pretty(
        &dir.join("populated/export-page-02.json"),
        &doc(
            export_request(None, Some("cursor-page-2")),
            accepted_export_envelope(&page_2, 1_700_000_600),
        ),
    );
    file_shas.push(("populated/export-page-01.json".into(), page_1_file.clone()));
    file_shas.push(("populated/export-page-02.json".into(), page_2_file.clone()));
    cases.push(json!({
        "id": "populated-export",
        "kind": "export",
        "shape": "request_envelope",
        "description": "Two-page populated export pinned to one snapshot_seq while the source keeps changing; the second page's observed timestamp is later than the first's. Covers a failed repair, a separately verified repair, an unconverged repair, an unverified repair, a corrected finding, a tombstone, missing evidence and declared-absent artifact/history gaps.",
        "files": [
            {"path": "populated/export-page-01.json", "sha256": page_1_file},
            {"path": "populated/export-page-02.json", "sha256": page_2_file},
        ],
        "expect": {"outcome": "accept"},
        "coverage": [
            "success", "failure", "unconverged", "unverified", "correction",
            "tombstone", "missing_evidence", "source_unavailable",
            "retention_gap", "pagination"
        ]
    }));

    // --- delta retry: resume after the populated checkpoint ---
    // The endpoint resolves in retained history (finding-a r2 was emitted in
    // the populated export), which is exactly what delta pagination permits.
    let delta_links = vec![link(
        45,
        ("delta-addresses", "r1", 1),
        Relation::RepairAddressesFinding,
        ("repair-c", "r1"),
        ("finding-a", "r2"),
        sha,
    )];
    let delta_page = export_page(
        (DELTA_SNAPSHOT, DELTA_SEQ, Some(SNAPSHOT_SEQ)),
        vec![],
        delta_links,
        vec![],
        vec![],
        (None, Some("checkpoint-delta".into())),
    );
    let delta_file = write_pretty(
        &dir.join("retry/delta-after-checkpoint.json"),
        &doc(
            export_request(Some("checkpoint-populated"), None),
            accepted_export_envelope(&delta_page, 1_700_001_200),
        ),
    );
    file_shas.push((
        "retry/delta-after-checkpoint.json".into(),
        delta_file.clone(),
    ));
    cases.push(json!({
        "id": "delta-retry",
        "kind": "export",
        "shape": "request_envelope",
        "description": "Resume export after the populated checkpoint. The link endpoint may resolve in retained history, exercising the delta path the populated checkpoint enables.",
        "files": [{"path": "retry/delta-after-checkpoint.json", "sha256": delta_file}],
        "expect": {"outcome": "accept"},
        "coverage": ["retry"]
    }));

    // --- retrieval export: one self-contained snapshot for R3 `history` ---
    // finding-x has two ordered attempts — a failed first attempt and a
    // later successful one — each bound to a verification (the failed
    // attempt's check failed; the successful one's passed). finding-y has
    // a declared verification binding whose head-binding the source could
    // not confirm, so it commits unbound coverage instead of a VALIDATES
    // edge. No gaps: `history` on finding-x can reach `answered`, on
    // finding-y it reports the unbound binding under `incomplete`.
    let retrieval_entities = vec![
        entity(
            50,
            "work",
            EntityPayload::Work {
                work_id: WORK.into(),
                version: 1,
                intent: Some("Reconcile the synthetic ledger.".into()),
                requirements: vec![revision_ref("req-1", "r1")],
                constraints: vec![revision_ref("inv-1", "r1")],
                dispatch_source: None,
            },
            sha,
        ),
        entity(
            50,
            "req-1",
            EntityPayload::Requirement {
                requirement_id: "req-1".into(),
                text: Some("Keep the ledger consistent.".into()),
                category: None,
                provenance: Provenance::Dispatch,
                source_revision: None,
            },
            sha,
        ),
        entity(
            50,
            "inv-1",
            EntityPayload::Invariant {
                invariant_id: "inv-1".into(),
                text: Some("One entry per ledger event.".into()),
                category: Some("ledger".into()),
                provenance: Provenance::Annotation,
                source_revision: None,
            },
            sha,
        ),
        entity(
            50,
            "exec-r",
            EntityPayload::Execution {
                execution_id: "exec-r".into(),
                work: revision_ref("work", "r1"),
                state: State::Passed,
                outcome: None,
                base_head: Some("head-r0".into()),
                result_head: Some("head-r2".into()),
                started_at: None,
                finished_at: None,
            },
            sha,
        ),
        entity(
            50,
            "invoke-r",
            EntityPayload::Invocation {
                invocation_id: "invoke-r".into(),
                execution: revision_ref("exec-r", "r1"),
                process_attempt_id: "process-r-1".into(),
                state: State::Passed,
            },
            sha,
        ),
        entity(
            51,
            "round-r",
            EntityPayload::ReviewRound {
                round_id: "round-r".into(),
                execution: revision_ref("exec-r", "r1"),
                change_id: "change-r".into(),
                reviewed_head: Some("head-r0".into()),
                completeness: Completeness::Complete,
                observation_id: None,
            },
            sha,
        ),
        entity(
            52,
            "finding-x",
            EntityPayload::FindingOccurrence {
                occurrence_id: "finding-x".into(),
                source_finding_key: "rule-ledger-flaky".into(),
                round: revision_ref("round-r", "r1"),
                reviewed_head: Some("head-r0".into()),
                body: Some("Ledger assertion intermittently fails.".into()),
                disposition: Disposition::Open,
                category: None,
                invariants: vec![],
            },
            sha,
        ),
        entity(
            52,
            "finding-y",
            EntityPayload::FindingOccurrence {
                occurrence_id: "finding-y".into(),
                source_finding_key: "rule-ledger-order".into(),
                round: revision_ref("round-r", "r1"),
                reviewed_head: Some("head-r0".into()),
                body: Some("Ledger events observed out of order.".into()),
                disposition: Disposition::Open,
                category: None,
                invariants: vec![],
            },
            sha,
        ),
        entity(
            53,
            "repair-x1",
            EntityPayload::RepairAttempt {
                attempt_id: "repair-x1".into(),
                execution: revision_ref("exec-r", "r1"),
                round: Some(revision_ref("round-r", "r1")),
                target_head: Some("head-r0".into()),
                result_head: Some("head-x1".into()),
                state: State::Failed,
                sequence: Some(1),
            },
            sha,
        ),
        entity(
            54,
            "repair-x2",
            EntityPayload::RepairAttempt {
                attempt_id: "repair-x2".into(),
                execution: revision_ref("exec-r", "r1"),
                round: Some(revision_ref("round-r", "r1")),
                target_head: Some("head-x1".into()),
                result_head: Some("head-x2".into()),
                state: State::Passed,
                sequence: Some(2),
            },
            sha,
        ),
        entity(
            55,
            "check-x1",
            EntityPayload::Verification {
                check_id: "check-x1".into(),
                name: "ledger check".into(),
                tested_head: Some("head-x1".into()),
                state: State::Failed,
                scope: VerificationScope::Targeted,
                exit_code: Some(1),
            },
            sha,
        ),
        entity(
            55,
            "check-x2",
            EntityPayload::Verification {
                check_id: "check-x2".into(),
                name: "ledger check".into(),
                tested_head: Some("head-x2".into()),
                state: State::Passed,
                scope: VerificationScope::Targeted,
                exit_code: Some(0),
            },
            sha,
        ),
        entity(
            56,
            "repair-y1",
            EntityPayload::RepairAttempt {
                attempt_id: "repair-y1".into(),
                execution: revision_ref("exec-r", "r1"),
                round: Some(revision_ref("round-r", "r1")),
                target_head: Some("head-r0".into()),
                result_head: Some("head-y1".into()),
                state: State::Running,
                sequence: Some(1),
            },
            sha,
        ),
        entity(
            57,
            "check-y1",
            EntityPayload::Verification {
                check_id: "check-y1".into(),
                name: "ledger check".into(),
                // A head the repair never produced: the declared binding
                // cannot be confirmed, so no VALIDATES edge commits.
                tested_head: Some("head-y1-other".into()),
                state: State::Passed,
                scope: VerificationScope::Targeted,
                exit_code: Some(0),
            },
            sha,
        ),
    ];
    let retrieval_links = vec![
        link(
            50,
            ("link-work-exec-r", "r1", 1),
            Relation::WorkHasExecution,
            ("work", "r1"),
            ("exec-r", "r1"),
            sha,
        ),
        link(
            50,
            ("link-exec-invoke-r", "r1", 1),
            Relation::ExecutionHasInvocation,
            ("exec-r", "r1"),
            ("invoke-r", "r1"),
            sha,
        ),
        link(
            51,
            ("link-exec-round-r", "r1", 1),
            Relation::ExecutionHasRound,
            ("exec-r", "r1"),
            ("round-r", "r1"),
            sha,
        ),
        link(
            52,
            ("link-round-finding-x", "r1", 1),
            Relation::RoundHasFinding,
            ("round-r", "r1"),
            ("finding-x", "r1"),
            sha,
        ),
        link(
            52,
            ("link-round-finding-y", "r1", 1),
            Relation::RoundHasFinding,
            ("round-r", "r1"),
            ("finding-y", "r1"),
            sha,
        ),
        link(
            53,
            ("link-exec-repair-x1", "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-r", "r1"),
            ("repair-x1", "r1"),
            sha,
        ),
        link(
            53,
            ("link-round-repair-x1", "r1", 1),
            Relation::RoundHasRepair,
            ("round-r", "r1"),
            ("repair-x1", "r1"),
            sha,
        ),
        link(
            53,
            ("binding-repair-x1", "r1", 1),
            Relation::RepairAddressesFinding,
            ("repair-x1", "r1"),
            ("finding-x", "r1"),
            sha,
        ),
        link(
            54,
            ("link-exec-repair-x2", "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-r", "r1"),
            ("repair-x2", "r1"),
            sha,
        ),
        link(
            54,
            ("link-round-repair-x2", "r1", 1),
            Relation::RoundHasRepair,
            ("round-r", "r1"),
            ("repair-x2", "r1"),
            sha,
        ),
        link(
            54,
            ("binding-repair-x2", "r1", 1),
            Relation::RepairAddressesFinding,
            ("repair-x2", "r1"),
            ("finding-x", "r1"),
            sha,
        ),
        link(
            55,
            ("binding-check-x1", "r1", 1),
            Relation::VerificationTestsRepair,
            ("check-x1", "r1"),
            ("repair-x1", "r1"),
            sha,
        ),
        link(
            55,
            ("binding-check-x2", "r1", 1),
            Relation::VerificationTestsRepair,
            ("check-x2", "r1"),
            ("repair-x2", "r1"),
            sha,
        ),
        link(
            56,
            ("link-exec-repair-y1", "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-r", "r1"),
            ("repair-y1", "r1"),
            sha,
        ),
        link(
            56,
            ("link-round-repair-y1", "r1", 1),
            Relation::RoundHasRepair,
            ("round-r", "r1"),
            ("repair-y1", "r1"),
            sha,
        ),
        link(
            56,
            ("binding-repair-y1", "r1", 1),
            Relation::RepairAddressesFinding,
            ("repair-y1", "r1"),
            ("finding-y", "r1"),
            sha,
        ),
        link(
            57,
            ("binding-check-y1", "r1", 1),
            Relation::VerificationTestsRepair,
            ("check-y1", "r1"),
            ("repair-y1", "r1"),
            sha,
        ),
    ];
    // The observations descriptor is declared retention-expired: its
    // coverage row warns on the artifact class without downgrading the
    // facts the committed records carry. Retrieval records share the
    // populated `observations` sha256 so their source_refs stay
    // digest-consistent; their locators point at keys the payload does
    // not contain, which is never dereferenced for an expired artifact.
    let retrieval_artifacts = vec![ArtifactDescriptor {
        availability: Availability::RetentionExpired,
        ..observations_descriptor.clone()
    }];
    fs::create_dir_all(dir.join("retrieval")).unwrap();
    let retrieval_page = export_page(
        (RETRIEVAL_SNAPSHOT, RETRIEVAL_SEQ, None),
        retrieval_entities,
        retrieval_links,
        retrieval_artifacts,
        vec![Gap {
            code: GapCode::RetentionExpired,
            scope: GapScope::Artifact {
                artifact_id: "observations".into(),
                sha256: payload_sha.clone(),
            },
            evidence_class: EvidenceClass::Artifact,
            reason: "Observation bundle expired from source retention.".into(),
        }],
        (None, Some("checkpoint-retrieval".into())),
    );
    let retrieval_file = write_pretty(
        &dir.join("retrieval/export.json"),
        &doc(
            export_request(None, None),
            accepted_export_envelope(&retrieval_page, 1_700_002_000),
        ),
    );
    file_shas.push(("retrieval/export.json".into(), retrieval_file.clone()));
    cases.push(json!({
        "id": "retrieval-export",
        "kind": "export",
        "shape": "request_envelope",
        "description": "Self-contained snapshot for R3 `history`: finding-x has a failed then a successful repair attempt each bound to a verification; finding-y has a declared verification binding withheld as unbound coverage. No history or revision gaps, so finding-x can answer `answered`.",
        "files": [{"path": "retrieval/export.json", "sha256": retrieval_file}],
        "expect": {"outcome": "accept"},
        "coverage": [
            "ordered_attempts", "bound_verification", "unbound_binding",
            "retention_gap"
        ]
    }));

    // --- retrieval delta: retract both verification bindings -----------
    // The source withdraws its verification bindings after the retrieval
    // checkpoint: `binding-check-x1` was bound (a VALIDATES edge exists)
    // and `binding-check-y1` was declared but withheld. The tombstones are
    // successor revisions of the link records themselves and resolve their
    // endpoints in retained history — `history` must report a retraction,
    // neither a still-bound check nor an "unbound" declaration.
    let retract_links = vec![
        make_record(
            70,
            ("binding-check-x1", "r2", 2),
            RecordKind::Link,
            Assertion::Observed,
            sha,
            RecordData::LinkTombstone {
                relation: Relation::VerificationTestsRepair,
                from: revision_ref("check-x1", "r1"),
                to: revision_ref("repair-x1", "r1"),
                reason: "Source withdrew the bound check.".into(),
            },
        ),
        make_record(
            70,
            ("binding-check-y1", "r2", 2),
            RecordKind::Link,
            Assertion::Observed,
            sha,
            RecordData::LinkTombstone {
                relation: Relation::VerificationTestsRepair,
                from: revision_ref("check-y1", "r1"),
                to: revision_ref("repair-y1", "r1"),
                reason: "Source withdrew the unconfirmed binding.".into(),
            },
        ),
    ];
    let retract_page = export_page(
        (RETRACT_SNAPSHOT, RETRACT_SEQ, Some(RETRIEVAL_SEQ)),
        vec![],
        retract_links,
        vec![],
        vec![],
        (None, Some("checkpoint-retract".into())),
    );
    let retract_file = write_pretty(
        &dir.join("retrieval/retract-bindings.json"),
        &doc(
            export_request(Some("checkpoint-retrieval"), None),
            accepted_export_envelope(&retract_page, 1_700_003_000),
        ),
    );
    file_shas.push((
        "retrieval/retract-bindings.json".into(),
        retract_file.clone(),
    ));
    cases.push(json!({
        "id": "retrieval-retract-bindings",
        "kind": "export",
        "shape": "request_envelope",
        "description": "Delta after the retrieval checkpoint that tombstones both verification bindings: the bound check-x1 link and the withheld check-y1 declaration. Each latest link revision is a retraction, not a bound edge or an unbound declaration.",
        "files": [{"path": "retrieval/retract-bindings.json", "sha256": retract_file}],
        "expect": {"outcome": "accept"},
        "coverage": ["tombstone", "retry"]
    }));

    // --- recall export: matching by invariant/category for R3 `recall` --
    // Six observed findings share category `contract-mismatch`, plus a
    // human-inference finding with the same category and a
    // model-interpretation finding that can never ground a match — more
    // than the default bundle cap, so `recall --category` truncates with
    // a dropped_bundles count. Three violates bindings reach invariant
    // `inv-1` by observed, human-inference and model-interpretation
    // edges; `inv-3` is declared but never violated (abstained anchor);
    // f-nc declares no category at all (cannot be excluded).
    let human = |rationale: &str| Assertion::HumanInference {
        author: "operator-a".into(),
        tool: "taisan-review".into(),
        version: "1.0.0".into(),
        rationale: rationale.into(),
    };
    let model = |rationale: &str| Assertion::ModelInterpretation {
        author: "taisan-interpret".into(),
        tool: "taisan-interpret".into(),
        version: "0.9.0".into(),
        rationale: rationale.into(),
    };
    let finding_payload = |key: &str, category: Option<&str>, invariants: Vec<RevisionRef>| {
        EntityPayload::FindingOccurrence {
            occurrence_id: key.replace("rule-", "finding-"),
            source_finding_key: key.into(),
            round: revision_ref("round-rc", "r1"),
            reviewed_head: Some("head-rc0".into()),
            body: Some(format!("Synthetic finding {key}.")),
            disposition: Disposition::Open,
            category: category.map(str::to_string),
            invariants,
        }
    };
    let mut recall_entities = vec![
        entity(
            60,
            "work",
            EntityPayload::Work {
                work_id: WORK.into(),
                version: 1,
                intent: Some("Reconcile the synthetic ledger.".into()),
                requirements: vec![],
                constraints: vec![
                    revision_ref("inv-1", "r1"),
                    revision_ref("inv-2", "r1"),
                    revision_ref("inv-3", "r1"),
                ],
                dispatch_source: None,
            },
            sha,
        ),
        entity(
            60,
            "inv-1",
            EntityPayload::Invariant {
                invariant_id: "inv-1".into(),
                text: Some("Ledger assertions hold under retry.".into()),
                category: Some("ledger".into()),
                provenance: Provenance::Annotation,
                source_revision: None,
            },
            sha,
        ),
        entity(
            60,
            "inv-2",
            EntityPayload::Invariant {
                invariant_id: "inv-2".into(),
                text: Some("Ledger events commit in order.".into()),
                category: Some("ordering".into()),
                provenance: Provenance::Annotation,
                source_revision: None,
            },
            sha,
        ),
        entity(
            60,
            "inv-3",
            EntityPayload::Invariant {
                invariant_id: "inv-3".into(),
                text: Some("Declared but never violated.".into()),
                category: None,
                provenance: Provenance::Annotation,
                source_revision: None,
            },
            sha,
        ),
        entity(
            61,
            "exec-rc",
            EntityPayload::Execution {
                execution_id: "exec-rc".into(),
                work: revision_ref("work", "r1"),
                state: State::Passed,
                outcome: None,
                base_head: Some("head-rc0".into()),
                result_head: Some("head-rc2".into()),
                started_at: None,
                finished_at: None,
            },
            sha,
        ),
        entity(
            61,
            "invoke-rc",
            EntityPayload::Invocation {
                invocation_id: "invoke-rc".into(),
                execution: revision_ref("exec-rc", "r1"),
                process_attempt_id: "process-rc-1".into(),
                state: State::Passed,
            },
            sha,
        ),
        entity(
            62,
            "round-rc",
            EntityPayload::ReviewRound {
                round_id: "round-rc".into(),
                execution: revision_ref("exec-rc", "r1"),
                change_id: "change-rc".into(),
                reviewed_head: Some("head-rc0".into()),
                completeness: Completeness::Complete,
                observation_id: None,
            },
            sha,
        ),
    ];
    // Twenty observed contract findings — one attempt each — so the
    // grounded match set exceeds the 20-bundle cap: recall must collect
    // uncapped and drop the §8-order tail, not whatever the collection
    // order produced first. The first six keep the original seqs; the
    // rest sit above the special-case findings (69–75).
    for (i, seq) in (1..=20u64).map(|i| (i, if i <= 6 { 62 + i } else { 83 + i })) {
        let sid = format!("f-c{i}");
        let mut payload = finding_payload(
            &format!("rule-contract-{i}"),
            Some("contract-mismatch"),
            vec![],
        );
        if let EntityPayload::FindingOccurrence { occurrence_id, .. } = &mut payload {
            *occurrence_id = sid.clone();
        }
        recall_entities.push(entity(seq, &sid, payload, sha));
    }
    recall_entities.push(entity(
        69,
        "f-i1",
        finding_payload("rule-inv-alpha", None, vec![revision_ref("inv-1", "r1")]),
        sha,
    ));
    recall_entities.push(entity(
        70,
        "f-hi",
        finding_payload("rule-inv-hint", None, vec![revision_ref("inv-1", "r1")]),
        sha,
    ));
    recall_entities.push(entity(
        71,
        "f-mi",
        finding_payload("rule-inv-phantom", None, vec![revision_ref("inv-1", "r1")]),
        sha,
    ));
    recall_entities.push(entity(
        72,
        "f-i2",
        finding_payload("rule-inv-order", None, vec![revision_ref("inv-2", "r1")]),
        sha,
    ));
    recall_entities.push(entity(
        73,
        "f-nc",
        finding_payload("rule-none", None, vec![]),
        sha,
    ));
    // Category is declared but the whole record is model interpretation:
    // it can never ground a --category match.
    recall_entities.push(entity_rev(
        74,
        ("f-mi2", "r1", 1),
        model("Model classified the finding category."),
        finding_payload("rule-contract-phantom", Some("contract-mismatch"), vec![]),
        sha,
    ));
    // A human-inference finding: it grounds a --category match, rendered
    // explicitly as inference.
    recall_entities.push(entity_rev(
        75,
        ("f-hc", "r1", 1),
        human("Operator classified the finding category."),
        finding_payload("rule-contract-hint", Some("contract-mismatch"), vec![]),
        sha,
    ));
    // A grounded match with no repair attempt (inv-4 <- f-i3), and an
    // invariant whose current revision is r2 while its only violates
    // edge binds the stale r1 (inv-5 <- f-i4): the edge is not a match.
    recall_entities.push(entity(
        84,
        "inv-4",
        EntityPayload::Invariant {
            invariant_id: "inv-4".into(),
            text: Some("Violated but never repaired.".into()),
            category: None,
            provenance: Provenance::Annotation,
            source_revision: None,
        },
        sha,
    ));
    recall_entities.push(entity(
        84,
        "inv-5",
        EntityPayload::Invariant {
            invariant_id: "inv-5".into(),
            text: Some("Renegotiated invariant text.".into()),
            category: None,
            provenance: Provenance::Annotation,
            source_revision: None,
        },
        sha,
    ));
    recall_entities.push(entity_rev(
        85,
        ("inv-5", "r2", 2),
        Assertion::Observed,
        EntityPayload::Invariant {
            invariant_id: "inv-5".into(),
            text: Some("Renegotiated invariant text, revision two.".into()),
            category: None,
            provenance: Provenance::Annotation,
            source_revision: None,
        },
        sha,
    ));
    recall_entities.push(entity(
        86,
        "f-i3",
        finding_payload("rule-inv-nowork", None, vec![revision_ref("inv-4", "r1")]),
        sha,
    ));
    recall_entities.push(entity(
        87,
        "f-i4",
        finding_payload("rule-inv-stale", None, vec![revision_ref("inv-5", "r1")]),
        sha,
    ));
    // One attempt + one bound verification per grounded finding.
    for (seq, repair, _finding, head, state) in [
        (80, "repair-c1", "f-c1", "head-c1", State::Passed),
        (81, "repair-c2", "f-c2", "head-c2", State::Failed),
        (82, "repair-c3", "f-c3", "head-c3", State::Passed),
        (83, "repair-c4", "f-c4", "head-c4", State::Passed),
        (84, "repair-c5", "f-c5", "head-c5", State::Failed),
        (85, "repair-c6", "f-c6", "head-c6", State::Passed),
        (86, "repair-i1", "f-i1", "head-i1", State::Passed),
        (87, "repair-hi", "f-hi", "head-hi", State::Passed),
        (88, "repair-i2", "f-i2", "head-i2", State::Passed),
        (89, "repair-hc", "f-hc", "head-hc", State::Passed),
    ] {
        recall_entities.push(entity(
            seq,
            repair,
            EntityPayload::RepairAttempt {
                attempt_id: repair.into(),
                execution: revision_ref("exec-rc", "r1"),
                round: Some(revision_ref("round-rc", "r1")),
                target_head: Some("head-rc0".into()),
                result_head: Some(head.into()),
                state,
                sequence: Some(1),
            },
            sha,
        ));
        let check = repair.replace("repair-", "check-");
        recall_entities.push(entity(
            seq,
            &check,
            EntityPayload::Verification {
                check_id: check.clone(),
                name: "recall check".into(),
                tested_head: Some(head.into()),
                state,
                scope: VerificationScope::Targeted,
                exit_code: Some(if state == State::Passed { 0 } else { 1 }),
            },
            sha,
        ));
    }
    for i in 7..=20u64 {
        let seq = 98 + i;
        let repair = format!("repair-c{i}");
        let check = format!("check-c{i}");
        let head = format!("head-c{i}");
        recall_entities.push(entity(
            seq,
            &repair,
            EntityPayload::RepairAttempt {
                attempt_id: repair.clone(),
                execution: revision_ref("exec-rc", "r1"),
                round: Some(revision_ref("round-rc", "r1")),
                target_head: Some("head-rc0".into()),
                result_head: Some(head.clone()),
                state: State::Passed,
                sequence: Some(1),
            },
            sha,
        ));
        recall_entities.push(entity(
            seq,
            &check,
            EntityPayload::Verification {
                check_id: check.clone(),
                name: "recall check".into(),
                tested_head: Some(head),
                state: State::Passed,
                scope: VerificationScope::Targeted,
                exit_code: Some(0),
            },
            sha,
        ));
    }
    let mut recall_links = vec![
        link(
            61,
            ("link-work-exec-rc", "r1", 1),
            Relation::WorkHasExecution,
            ("work", "r1"),
            ("exec-rc", "r1"),
            sha,
        ),
        link(
            61,
            ("link-exec-invoke-rc", "r1", 1),
            Relation::ExecutionHasInvocation,
            ("exec-rc", "r1"),
            ("invoke-rc", "r1"),
            sha,
        ),
        link(
            62,
            ("link-exec-round-rc", "r1", 1),
            Relation::ExecutionHasRound,
            ("exec-rc", "r1"),
            ("round-rc", "r1"),
            sha,
        ),
        // The three violates bindings into inv-1 — one per grounding
        // assertion kind — plus the observed binding into inv-2.
        link(
            69,
            ("binding-inv-i1", "r1", 1),
            Relation::FindingViolatesInvariant,
            ("f-i1", "r1"),
            ("inv-1", "r1"),
            sha,
        ),
        link_as(
            70,
            ("binding-inv-hi", "r1", 1),
            Relation::FindingViolatesInvariant,
            ("f-hi", "r1"),
            ("inv-1", "r1"),
            human("Operator linked the finding to the invariant."),
            sha,
        ),
        link_as(
            71,
            ("binding-inv-mi", "r1", 1),
            Relation::FindingViolatesInvariant,
            ("f-mi", "r1"),
            ("inv-1", "r1"),
            model("Model linked the finding to the invariant."),
            sha,
        ),
        link(
            72,
            ("binding-inv-i2", "r1", 1),
            Relation::FindingViolatesInvariant,
            ("f-i2", "r1"),
            ("inv-2", "r1"),
            sha,
        ),
        // A grounded match with no repair evidence at all.
        link(
            120,
            ("binding-inv-i3", "r1", 1),
            Relation::FindingViolatesInvariant,
            ("f-i3", "r1"),
            ("inv-4", "r1"),
            sha,
        ),
        // A violates edge written against the STALE r1 anchor — the
        // current invariant is r2, so this edge is not a match.
        link(
            121,
            ("binding-inv-i4", "r1", 1),
            Relation::FindingViolatesInvariant,
            ("f-i4", "r1"),
            ("inv-5", "r1"),
            sha,
        ),
    ];
    for (seq, finding) in [
        (63, "f-c1"),
        (64, "f-c2"),
        (65, "f-c3"),
        (66, "f-c4"),
        (67, "f-c5"),
        (68, "f-c6"),
        (69, "f-i1"),
        (70, "f-hi"),
        (71, "f-mi"),
        (72, "f-i2"),
        (73, "f-nc"),
        (74, "f-mi2"),
        (75, "f-hc"),
        (86, "f-i3"),
        (87, "f-i4"),
        (90, "f-c7"),
        (91, "f-c8"),
        (92, "f-c9"),
        (93, "f-c10"),
        (94, "f-c11"),
        (95, "f-c12"),
        (96, "f-c13"),
        (97, "f-c14"),
        (98, "f-c15"),
        (99, "f-c16"),
        (100, "f-c17"),
        (101, "f-c18"),
        (102, "f-c19"),
        (103, "f-c20"),
    ] {
        recall_links.push(link(
            seq,
            (&format!("link-round-{finding}"), "r1", 1),
            Relation::RoundHasFinding,
            ("round-rc", "r1"),
            (finding, "r1"),
            sha,
        ));
    }
    for (seq, repair, finding) in [
        (80, "repair-c1", "f-c1"),
        (81, "repair-c2", "f-c2"),
        (82, "repair-c3", "f-c3"),
        (83, "repair-c4", "f-c4"),
        (84, "repair-c5", "f-c5"),
        (85, "repair-c6", "f-c6"),
        (86, "repair-i1", "f-i1"),
        (87, "repair-hi", "f-hi"),
        (88, "repair-i2", "f-i2"),
        (89, "repair-hc", "f-hc"),
        (105, "repair-c7", "f-c7"),
        (106, "repair-c8", "f-c8"),
        (107, "repair-c9", "f-c9"),
        (108, "repair-c10", "f-c10"),
        (109, "repair-c11", "f-c11"),
        (110, "repair-c12", "f-c12"),
        (111, "repair-c13", "f-c13"),
        (112, "repair-c14", "f-c14"),
        (113, "repair-c15", "f-c15"),
        (114, "repair-c16", "f-c16"),
        (115, "repair-c17", "f-c17"),
        (116, "repair-c18", "f-c18"),
        (117, "repair-c19", "f-c19"),
        (118, "repair-c20", "f-c20"),
    ] {
        recall_links.push(link(
            seq,
            (&format!("link-exec-{repair}"), "r1", 1),
            Relation::ExecutionHasRepair,
            ("exec-rc", "r1"),
            (repair, "r1"),
            sha,
        ));
        recall_links.push(link(
            seq,
            (&format!("binding-{repair}"), "r1", 1),
            Relation::RepairAddressesFinding,
            (repair, "r1"),
            (finding, "r1"),
            sha,
        ));
        let check = repair.replace("repair-", "check-");
        recall_links.push(link(
            seq,
            (&format!("binding-{check}"), "r1", 1),
            Relation::VerificationTestsRepair,
            (&check, "r1"),
            (repair, "r1"),
            sha,
        ));
    }
    // The ~197-record snapshot splits across two pages of at most 100
    // records — the fixture replay pins the engine's 100-record limit.
    // The split is positional but safe: every link is emitted after its
    // endpoint entities in insertion order, so no page references an
    // entity that has not been committed by an earlier page.
    let mut entities = recall_entities.into_iter();
    let entities_1: Vec<_> = entities.by_ref().take(60).collect();
    let entities_2: Vec<_> = entities.collect();
    let mut links = recall_links.into_iter();
    let links_1: Vec<_> = links.by_ref().take(40).collect();
    let links_2: Vec<_> = links.collect();
    let recall_page_1 = export_page(
        ("snapshot-recall", 130, None),
        entities_1,
        links_1,
        vec![],
        vec![],
        (Some("cursor-recall-2".into()), None),
    );
    let recall_page_2 = export_page(
        ("snapshot-recall", 130, None),
        entities_2,
        links_2,
        vec![],
        vec![],
        (None, Some("checkpoint-recall".into())),
    );
    let recall_file_1 = write_pretty(
        &dir.join("retrieval/recall-page-01.json"),
        &doc(
            export_request(None, None),
            accepted_export_envelope(&recall_page_1, 1_700_004_000),
        ),
    );
    let recall_file_2 = write_pretty(
        &dir.join("retrieval/recall-page-02.json"),
        &doc(
            export_request(None, Some("cursor-recall-2")),
            accepted_export_envelope(&recall_page_2, 1_700_004_600),
        ),
    );
    file_shas.push((
        "retrieval/recall-page-01.json".into(),
        recall_file_1.clone(),
    ));
    file_shas.push((
        "retrieval/recall-page-02.json".into(),
        recall_file_2.clone(),
    ));
    cases.push(json!({
        "id": "retrieval-recall",
        "kind": "export",
        "shape": "request_envelope",
        "description": "Two-page self-contained snapshot for R3 recall: twenty observed contract-mismatch findings plus human-inference and model-interpretation category candidates, observed/human-inference/model-interpretation violates bindings into inv-1, an observed binding into inv-2, an unviolated anchor inv-3, a violated-but-unrepaired anchor inv-4, a stale-revision violates edge into inv-5, and an uncategorized finding.",
        "files": [
            {"path": "retrieval/recall-page-01.json", "sha256": recall_file_1},
            {"path": "retrieval/recall-page-02.json", "sha256": recall_file_2},
        ],
        "expect": {"outcome": "accept"},
        "coverage": ["assertion", "retry", "pagination"]
    }));

    // --- explain export: record-level detail for R3 `explain` ---------
    // Two standalone findings with no link records at all — `edges: []`
    // must be emitted, not omitted. `f-plain` cites the served
    // observations artifact (resolvable); `f-orphan` cites a digest the
    // source never delivered (absent).
    let ghost_sha = sha256(b"artifact bytes the source never delivered");
    let explain_page = export_page(
        ("snapshot-explain", 140, None),
        vec![
            entity(
                3,
                "f-plain",
                finding_payload("rule-plain", None, vec![]),
                sha,
            ),
            make_record_with_refs(
                4,
                ("f-orphan", "r1", 1),
                RecordKind::Entity,
                Assertion::Observed,
                vec![SourceRef {
                    artifact_id: "ghost".into(),
                    sha256: ghost_sha,
                    locator: Locator::JsonPointer {
                        pointer: "/f-orphan/r1".into(),
                    },
                }],
                RecordData::Entity {
                    entity: finding_payload("rule-orphan", None, vec![]),
                },
            ),
        ],
        vec![],
        vec![observations_descriptor.clone()],
        vec![],
        (None, Some("checkpoint-explain".into())),
    );
    let explain_file = write_pretty(
        &dir.join("retrieval/explain.json"),
        &doc(
            export_request(None, None),
            accepted_export_envelope(&explain_page, 1_700_005_000),
        ),
    );
    file_shas.push(("retrieval/explain.json".into(), explain_file.clone()));
    cases.push(json!({
        "id": "retrieval-explain",
        "kind": "export",
        "shape": "request_envelope",
        "description": "Self-contained snapshot for R3 explain: two standalone findings with no incident edges — one citing the served observations artifact (resolvable), one citing a digest the source never delivered (absent).",
        "files": [{"path": "retrieval/explain.json", "sha256": explain_file}],
        "expect": {"outcome": "accept"},
        "coverage": ["artifact"]
    }));

    // --- error envelopes ---
    for (file, code, message) in [
        (
            "errors/snapshot-expired.json",
            ErrorCode::SnapshotExpired,
            "Snapshot expired.",
        ),
        (
            "errors/checkpoint-expired.json",
            ErrorCode::CheckpointExpired,
            "Checkpoint expired.",
        ),
    ] {
        let sha = write_pretty(
            &dir.join(file),
            &error_envelope(CommandKind::EvidenceExport, code, message),
        );
        file_shas.push((file.into(), sha.clone()));
        cases.push(json!({
            "id": file.trim_start_matches("errors/").trim_end_matches(".json"),
            "kind": "export",
            "shape": "envelope",
            "description": "Typed error envelope for an expired export token.",
            "files": [{"path": file, "sha256": sha}],
            "expect": {"outcome": "error", "code": serde_json::to_value(code).unwrap()},
            "coverage": ["expired_token"]
        }));
    }
    for (file, code, message) in [
        (
            "errors/artifact-unavailable.json",
            ErrorCode::ArtifactUnavailable,
            "Artifact unavailable.",
        ),
        (
            "errors/artifact-too-large.json",
            ErrorCode::ArtifactTooLarge,
            "Artifact too large.",
        ),
        (
            "errors/digest-mismatch.json",
            ErrorCode::DigestMismatch,
            "Digest mismatch.",
        ),
    ] {
        let sha = write_pretty(
            &dir.join(file),
            &error_envelope(CommandKind::EvidenceArtifact, code, message),
        );
        file_shas.push((file.into(), sha.clone()));
        cases.push(json!({
            "id": file.trim_start_matches("errors/").trim_end_matches(".json"),
            "kind": "artifact",
            "shape": "envelope",
            "description": "Typed error envelope for an artifact request failure.",
            "files": [{"path": file, "sha256": sha}],
            "expect": {"outcome": "error", "code": serde_json::to_value(code).unwrap()},
            "coverage": ["artifact_error"]
        }));
    }

    // --- artifact fetch: accepted receipt plus payload bytes ---
    let artifact_request = json!({
        "protocol_version": PROTOCOL,
        "artifact_id": "observations",
        "sha256": payload_sha,
    });
    let artifact_result = ArtifactResult {
        protocol_version: ProtocolVersion::V1,
        descriptor: observations_descriptor.clone(),
        bytes_written: payload_len,
    };
    let artifact_doc = doc(
        artifact_request,
        serde_json::to_value(QueryEnvelope {
            schema_version: SchemaVersion::V1,
            status: QueryStatus::Accepted,
            command: Some(QueryCommand {
                id: None,
                kind: CommandKind::EvidenceArtifact,
                actor: "rui-fixture".into(),
                idempotency_key: None,
            }),
            work_id: None,
            execution_id: None,
            result: Some(artifact_result),
            reason: None,
            evidence_refs: vec![],
            sources: None,
            as_of: None,
        })
        .unwrap(),
    );
    let artifact_file = write_pretty(
        &dir.join("artifacts/fetch-observations.json"),
        &artifact_doc,
    );
    file_shas.push((
        "artifacts/fetch-observations.json".into(),
        artifact_file.clone(),
    ));
    cases.push(json!({
        "id": "artifact-fetch",
        "kind": "artifact",
        "shape": "request_envelope",
        "description": "Artifact request returning the observations payload; descriptor digests verify against the literal payload bytes.",
        "files": [{"path": "artifacts/fetch-observations.json", "sha256": artifact_file}],
        "payload": {"path": "artifacts/observations.json", "sha256": payload_sha},
        "expect": {"outcome": "accept"},
        "coverage": ["artifact_success", "present_valid"]
    }));

    // --- tampered evidence: a valid page with one corrupted body digest ---
    let mut tampered: Value = serde_json::from_str(
        &fs::read_to_string(dir.join("populated/export-page-02.json")).unwrap(),
    )
    .unwrap();
    {
        let record = &mut tampered["envelope"]["result"]["entities"][0];
        let digest = record["body_sha256"].as_str().unwrap();
        let flipped = if digest.starts_with('0') { '1' } else { '0' };
        record["body_sha256"] = Value::String(format!("{flipped}{}", &digest[1..]));
    }
    let tampered_sha = write_pretty(&dir.join("errors/tampered-body.json"), &tampered);
    file_shas.push(("errors/tampered-body.json".into(), tampered_sha.clone()));
    cases.push(json!({
        "id": "tampered-body",
        "kind": "export",
        "shape": "request_envelope",
        "description": "Present-but-invalid evidence: a well-formed page whose first record digest does not match its literal body bytes.",
        "files": [{"path": "errors/tampered-body.json", "sha256": tampered_sha}],
        "expect": {"outcome": "reject", "error": "BodyDigest"},
        "coverage": ["present_invalid", "tampered_digest"]
    }));

    // --- unknown major protocol version: a bare page document ---
    let mut unknown: Value = serde_json::from_str(
        &fs::read_to_string(dir.join("populated/export-page-01.json")).unwrap(),
    )
    .unwrap();
    unknown["envelope"]["result"]["protocol_version"] = json!("rui-evidence/9");
    let unknown = unknown["envelope"]["result"].clone();
    let unknown_sha = write_pretty(&dir.join("errors/unknown-version.json"), &unknown);
    file_shas.push(("errors/unknown-version.json".into(), unknown_sha.clone()));
    cases.push(json!({
        "id": "unknown-version",
        "kind": "page",
        "shape": "page",
        "description": "A bare export page carrying an unknown major protocol version.",
        "files": [{"path": "errors/unknown-version.json", "sha256": unknown_sha}],
        "expect": {"outcome": "reject", "error": "UnsupportedProtocol"},
        "coverage": ["unknown_version"]
    }));

    let manifest = json!({
        "manifest_version": "rui-fixtures/1",
        "protocol_version": PROTOCOL,
        "generated_by": "cargo run --example gen_fixtures",
        "cases": cases,
    });
    write_pretty(&dir.join("manifest.json"), &manifest);
    let mut summary = String::new();
    for (path, _) in &file_shas {
        let _ = writeln!(summary, "  {path}");
    }
    println!("wrote {} fixture files:\n{summary}", file_shas.len() + 1);
}

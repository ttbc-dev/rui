//! Sync recovery matrix — one test per s0 row (docs/architecture.md
//! RM-1..RM-22) plus the issue's acceptance criteria, driven through the
//! real pipeline: fixture `EvidenceSource` → staging → receipts → objects
//! → normalize → Relate commit → report.

use rui::graph::{GraphStore, SourceState};
use rui::home::Home;
use rui::limits::Limits;
use rui::lock::{HomeLock, LockMode};
use rui::model::{CoverageCode, EdgeState, EvidenceClass};
use rui::output::{ExitClass, RuiError};
use rui::protocol::{ArtifactRequest, ExportRequest};
use rui::source::{EvidenceSource, FetchedPage, FixtureSource, SourceError};
use rui::sync::{self, CrashPoint, SyncReport};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

fn doc(rel: &str) -> Vec<u8> {
    fs::read(fixture_dir().join(rel)).unwrap()
}

/// The populated export plus its `observations` artifact — the complete
/// happy-path tape.
fn populated_source() -> FixtureSource {
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("populated/export-page-02.json"));
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    source
}

fn init_home() -> (tempfile::TempDir, Home) {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::resolve(Some(dir.path().join("rui-home")), None, None, None).unwrap();
    home.init().unwrap();
    (dir, home)
}

fn run(home: &Home, source: &mut dyn EvidenceSource) -> Result<SyncReport, RuiError> {
    sync::sync(home, source, &Limits::default())
}

fn open(home: &Home) -> GraphStore {
    GraphStore::open(&home.path().join("graph")).unwrap()
}

fn staging_entries(home: &Home) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(home.path().join("staging"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into())
        .collect();
    names.sort();
    names
}

fn receipt_dirs(home: &Home) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(home.path().join("receipts"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into())
        .collect();
    names.sort();
    names
}

fn state(home: &Home) -> Option<SourceState> {
    open(home).source_state().unwrap()
}

/// Build a fixture doc from `rel` with `mutate` applied to the decoded
/// document (keeps the recorded request shape intact).
fn mutated_doc(rel: &str, mutate: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let mut value: serde_json::Value = serde_json::from_slice(&doc(rel)).unwrap();
    mutate(&mut value);
    serde_json::to_vec(&value).unwrap()
}

/// A delta page envelope: empty (or as-mutated) record sets that resume
/// `after` the populated checkpoint and carry `checkpoint`.
fn delta_doc(
    after: &str,
    checkpoint: &str,
    snapshot_seq: u64,
    mutate_page: impl FnOnce(&mut serde_json::Value),
) -> Vec<u8> {
    mutated_doc("retry/delta-after-checkpoint.json", |doc| {
        doc["request"]["after"] = serde_json::json!(after);
        let page = &mut doc["envelope"]["result"];
        page["checkpoint"] = serde_json::json!(checkpoint);
        page["snapshot_seq"] = serde_json::json!(snapshot_seq);
        mutate_page(page);
        // The accepted-envelope watermark binds as_of to snapshot_seq.
        doc["envelope"]["as_of"] = page["snapshot_seq"].clone();
    })
}

fn error_envelope(code: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "schema_version": "1",
        "status": "error",
        "reason": {"code": code, "message": format!("{code} from the source")},
        "evidence_refs": []
    }))
    .unwrap()
}

// --- happy path + success rows (RM-9/RM-18/RM-19/RM-20) ---------------------

#[test]
fn initial_sync_commits_export_end_to_end() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    let report = run(&home, &mut source).unwrap();

    assert_eq!(report.pages, 2);
    assert_eq!(report.records, 45);
    assert_eq!(report.artifacts, 1, "only the available descriptor fetches");
    assert_eq!(report.checkpoint, "checkpoint-populated");
    assert_eq!(report.snapshot_seq, 40, "RM-19: pages stay pinned");
    assert!(!report.unchanged);
    assert!(report.nodes > 0 && report.edges > 0);

    // P6: staging removed; receipts durable with verbatim page bytes.
    assert!(staging_entries(&home).is_empty());
    assert_eq!(receipt_dirs(&home), vec![report.receipt_id.clone()]);
    let pages_dir = home
        .path()
        .join("receipts")
        .join(&report.receipt_id)
        .join("pages");
    assert!(pages_dir.join("0000.json").is_file());
    assert!(pages_dir.join("0001.json").is_file());
    let staged: serde_json::Value =
        serde_json::from_slice(&fs::read(pages_dir.join("0000.json")).unwrap()).unwrap();
    let original: serde_json::Value =
        serde_json::from_slice(&doc("populated/export-page-01.json")).unwrap();
    assert_eq!(
        staged, original["envelope"],
        "receipt is the envelope verbatim"
    );

    // The artifact landed content-addressed before the commit (P3 < P5).
    let object = home
        .path()
        .join("objects/sha256")
        .join("f9f5d4445ca6451eee0a0d1e684bcc4859811bac4668e7a04c596434c7d331f4");
    assert_eq!(
        fs::read(&object).unwrap(),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap()
    );

    // Published state: the checkpoint and the batch committed together.
    let store = open(&home);
    let state = store.source_state().unwrap().unwrap();
    assert_eq!(state.checkpoint, "checkpoint-populated");
    assert_eq!(state.snapshot_seq, 40);
    assert_eq!(state.receipt_id.as_deref(), Some(report.sync_id.as_str()));
    assert_eq!(state.record_count, 45);
    assert_eq!(state.artifact_count, 1);
    assert_eq!(store.ledger_rows().unwrap().len(), 45);

    // RM-18: declared gaps committed as coverage, never fabricated edges.
    let coverage = store.coverage().unwrap();
    assert!(
        coverage.iter().any(
            |c| c.class == EvidenceClass::Artifact && c.code == CoverageCode::SourceUnavailable
        ),
        "the unavailable artifact is coverage, not a fetch"
    );
    assert!(
        coverage
            .iter()
            .any(|c| c.class == EvidenceClass::History && c.code == CoverageCode::RetentionExpired),
        "the retention gap is coverage"
    );

    // RM-18: the report itself carries the declared coverage rows —
    // the rows this export surfaced, not just a count.
    assert!(
        report.coverage.iter().any(
            |c| c.class == EvidenceClass::Artifact && c.code == CoverageCode::SourceUnavailable
        ),
        "the report carries the unavailable-artifact coverage row"
    );
    assert!(
        report
            .coverage
            .iter()
            .any(|c| c.class == EvidenceClass::History && c.code == CoverageCode::RetentionExpired),
        "the report carries the retention coverage row"
    );

    // RM-20: the correction is current, history is retained, the
    // tombstone retired the record from current reads.
    let current = store.current_node("finding-a").unwrap().unwrap();
    assert_eq!(current.provenance.identity.revision.as_str(), "r2");
    assert!(store.node_revision("finding-a", "r1").unwrap().is_some());
    assert!(
        store.current_node("finding-b").unwrap().is_none(),
        "the tombstoned finding has no current revision"
    );
    assert!(
        store.node_revision("finding-b", "r1").unwrap().is_some(),
        "its prior revision stays in history"
    );
    // The link tombstone is likewise retained-but-retracted.
    let retracted = store.edge_revisions("link-round-repair-c", "r2").unwrap();
    assert_eq!(retracted.len(), 1);
    assert!(matches!(retracted[0].state, EdgeState::Retracted { .. }));
}

#[test]
fn resync_over_same_checkpoint_reports_unchanged() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();
    let ledger_before = open(&home).ledger_rows().unwrap();

    // An empty delta at the stored checkpoint: nothing new arrives.
    let mut second = FixtureSource::new();
    second.push_export_doc(delta_doc(
        "checkpoint-populated",
        "checkpoint-delta-empty",
        46,
        |page| {
            page["entities"] = serde_json::json!([]);
            page["links"] = serde_json::json!([]);
        },
    ));
    let report = run(&home, &mut second).unwrap();
    assert_eq!(report.records, 0);
    assert!(report.unchanged, "RM-21: a no-op delta reports unchanged");
    assert_eq!(report.checkpoint, "checkpoint-delta-empty");
    assert_eq!(open(&home).ledger_rows().unwrap(), ledger_before);
}

#[test]
fn redelivering_committed_content_is_unchanged_and_refetches_nothing() {
    let (_dir, home) = init_home();
    let mut first = populated_source();
    run(&home, &mut first).unwrap();

    // A delta re-delivering page-01's records, links, gaps and artifact
    // descriptors verbatim: every endpoint resolves against retained
    // history exactly as in the original export, so the whole batch is
    // already held.
    let page01: serde_json::Value =
        serde_json::from_slice(&doc("populated/export-page-01.json")).unwrap();
    let mut result = page01["envelope"]["result"].clone();
    // The finding-b@r1 body gap is declared on populated page 2; a
    // producer redelivering the record must re-declare its required gap.
    let page02: serde_json::Value =
        serde_json::from_slice(&doc("populated/export-page-02.json")).unwrap();
    let finding_b_gap = page02["envelope"]["result"]["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["scope"]["record"]["source_id"] == "finding-b")
        .unwrap()
        .clone();
    // The source re-emits the retained window under fresh change
    // sequences: identical bodies, so every record is already held.
    // Shifting every change_seq by the same offset preserves the
    // page's required ordering.
    for coll in ["entities", "links"] {
        for rec in result[coll].as_array_mut().unwrap() {
            let seq = rec["change_seq"].as_u64().unwrap();
            rec["change_seq"] = serde_json::json!(seq + 40);
        }
    }
    let mut second = FixtureSource::new();
    second.push_export_doc(delta_doc(
        "checkpoint-populated",
        "checkpoint-replay",
        60,
        move |page| {
            page["entities"] = result["entities"].clone();
            page["links"] = result["links"].clone();
            page["gaps"] = result["gaps"].clone();
            page["gaps"]
                .as_array_mut()
                .unwrap()
                .push(finding_b_gap.clone());
            page["artifacts"] = result["artifacts"].clone();
        },
    ));
    let report = run(&home, &mut second).unwrap();
    assert!(report.records > 0, "the delta re-delivers held records");
    assert_eq!(
        report.artifacts, 0,
        "stored objects verify in place — content addressing skips the fetch"
    );
    assert!(
        report.unchanged,
        "RM-21: redelivery of already-held content reports unchanged"
    );
}

#[test]
fn a_full_redelivery_of_stored_revisions_reports_unchanged() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    let first = run(&home, &mut source).unwrap();
    assert!(!first.unchanged, "a first sync is all new");
    assert_eq!(open(&home).ledger_rows().unwrap().len(), 45);

    // A legal delta that re-emits both populated pages: page 1 resumes
    // from the stored checkpoint while both pages declare `after_seq` 2,
    // below the retention boundary's first record (`change_seq` 3). All
    // 45 delivered revisions are already in the ledger, so the upsert
    // adds no rows even though `records` counts every delivered one.
    let mut replay = FixtureSource::new();
    replay.push_export_doc(mutated_doc("populated/export-page-01.json", |doc| {
        doc["request"]["after"] = serde_json::json!("checkpoint-populated");
        doc["envelope"]["result"]["after_seq"] = serde_json::json!(2);
    }));
    replay.push_export_doc(mutated_doc("populated/export-page-02.json", |doc| {
        doc["envelope"]["result"]["after_seq"] = serde_json::json!(2);
        doc["envelope"]["result"]["checkpoint"] = serde_json::json!("checkpoint-redelivered");
    }));
    replay.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );

    let report = run(&home, &mut replay).unwrap();
    assert_eq!(report.records, 45, "records counts delivered revisions");
    assert!(
        report.unchanged,
        "RM-21: redelivering stored revisions adds nothing to the store"
    );
    assert_eq!(report.checkpoint, "checkpoint-redelivered");
    let store = open(&home);
    assert_eq!(store.ledger_rows().unwrap().len(), 45);
    assert_eq!(
        store.source_state().unwrap().unwrap().checkpoint,
        "checkpoint-redelivered",
        "the checkpoint still advances on an idempotent re-sync"
    );
}

/// The populated page 2 without its declared Artifact gap: the raw-log
/// descriptor still declares the artifact unavailable, so the absence is
/// known from the descriptor alone.
fn unavailable_descriptor_page_without_gap() -> Vec<u8> {
    mutated_doc("populated/export-page-02.json", |doc| {
        let gaps = doc["envelope"]["result"]["gaps"]
            .as_array_mut()
            .expect("populated page has gaps");
        gaps.retain(|gap| gap["scope"]["kind"] != "artifact");
    })
}

#[test]
fn a_descriptor_declared_absence_commits_and_resyncs_unchanged() {
    // RM-9/source-contract Class B: a descriptor declaring `unavailable`
    // commits as Artifact coverage even when the page carries no matching
    // Artifact gap. A redelivery of the same declaration must add no row.
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(unavailable_descriptor_page_without_gap());
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    let first = run(&home, &mut source).unwrap();
    assert!(!first.unchanged, "a first sync is all new");
    let store = open(&home);
    let coverage = store.coverage().unwrap();
    let raw_log: Vec<_> = coverage
        .iter()
        .filter(|c| {
            c.class == EvidenceClass::Artifact
                && matches!(
                    &c.scope,
                    rui::model::CoverageScope::Artifact { artifact_id, .. }
                        if artifact_id == "raw-log"
                )
        })
        .collect();
    assert_eq!(raw_log.len(), 1, "coverage: {coverage:?}");
    assert_eq!(raw_log[0].code, CoverageCode::SourceUnavailable);
    assert!(
        raw_log[0].reason.contains("raw-log") && raw_log[0].reason.contains("unavailable"),
        "the synthesized reason is descriptor-derived: {}",
        raw_log[0].reason
    );
    let coverage_rows = coverage.len();
    drop(store);

    // Redeliver the same pages and the same descriptor declaration.
    let mut replay = FixtureSource::new();
    replay.push_export_doc(mutated_doc("populated/export-page-01.json", |doc| {
        doc["request"]["after"] = serde_json::json!("checkpoint-populated");
        doc["envelope"]["result"]["after_seq"] = serde_json::json!(2);
    }));
    replay.push_export_doc(mutated_doc("populated/export-page-02.json", |doc| {
        let page = &mut doc["envelope"]["result"];
        page["after_seq"] = serde_json::json!(2);
        page["checkpoint"] = serde_json::json!("checkpoint-redelivered");
        let gaps = page["gaps"]
            .as_array_mut()
            .expect("populated page has gaps");
        gaps.retain(|gap| gap["scope"]["kind"] != "artifact");
    }));
    replay.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    let report = run(&home, &mut replay).unwrap();
    assert!(
        report.unchanged,
        "RM-21: an identical descriptor declaration adds no coverage row"
    );
    let coverage = open(&home).coverage().unwrap();
    assert_eq!(coverage.len(), coverage_rows, "coverage: {coverage:?}");
    assert_eq!(
        coverage
            .iter()
            .filter(|c| c.class == EvidenceClass::Artifact)
            .count(),
        1,
        "the artifact absence is not doubled"
    );
}

#[test]
fn a_new_coverage_row_alone_is_not_unchanged() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();

    // No records arrive, but one newly declared gap is a coverage change.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(delta_doc(
        "checkpoint-populated",
        "checkpoint-delta-gap",
        46,
        |page| {
            page["entities"] = serde_json::json!([]);
            page["links"] = serde_json::json!([]);
            page["gaps"] = serde_json::json!([{
                "code": "not_recorded",
                "scope": {
                    "kind": "revision",
                    "record": {"source_id": "finding-z", "revision": "r1"}
                },
                "evidence_class": "body",
                "reason": "never recorded"
            }]);
        },
    ));
    let report = run(&home, &mut delta).unwrap();
    assert_eq!(report.records, 0);
    assert_eq!(report.coverage.len(), 1);
    assert!(!report.unchanged, "a new coverage row is not unchanged");
}

#[test]
fn delta_endpoints_resolve_against_stored_history() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();

    // The retry tape emits one link whose endpoints are stored, not
    // re-emitted — it must resolve into retained history and commit.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retry/delta-after-checkpoint.json"));
    let report = run(&home, &mut delta).unwrap();
    assert_eq!(report.records, 1);
    assert!(
        !report.unchanged,
        "a genuinely new revision is not an unchanged sync"
    );
    assert_eq!(report.checkpoint, "checkpoint-delta");

    let store = open(&home);
    let edges = store.edge_revisions("delta-addresses", "r1").unwrap();
    assert_eq!(edges.len(), 1, "the delta link committed as an edge");
    let finding_r2 = store.node_revision("finding-a", "r2").unwrap().unwrap();
    assert_eq!(edges[0].to, finding_r2.id);
    // Absent-from-delta records are never deletions (AC): finding-a r1
    // was not in this export but stays stored.
    assert!(store.node_revision("finding-a", "r1").unwrap().is_some());
    assert_eq!(store.ledger_rows().unwrap().len(), 46);
}

// --- failure rows ---------------------------------------------------------

#[test]
fn busy_lock_fails_fast_and_creates_no_staging() {
    let (_dir, home) = init_home();
    // Another handle holds the exclusive lock (RM-1).
    let mut holder = HomeLock::open(&home.lock_path()).unwrap();
    let _guard = holder.acquire(LockMode::Exclusive).unwrap();

    let mut source = populated_source();
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
    assert!(staging_entries(&home).is_empty(), "P0 fails before P1");
}

#[test]
fn mid_sequence_source_error_publishes_nothing() {
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    // RM-2: the call that follows simply fails — a source fault, not a
    // coverage signal.
    source.push_export_doc(error_envelope("invalid_cursor"));
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Source);
    assert_eq!(err.exit_code(), 3);
    assert!(state(&home).is_none(), "nothing published");
    // Issue #16 AC: a handled failure keeps its staging for diagnosis —
    // the failed export's raw pages are the only copy (receipts only
    // promote on a completed sequence). The next sync's P1 sweep
    // reclaims it like a crash orphan.
    assert_eq!(staging_entries(&home).len(), 1, "failed staging kept");
    assert!(receipt_dirs(&home).is_empty(), "no promoted receipts");

    let mut retry = populated_source();
    run(&home, &mut retry).unwrap();
    assert!(
        staging_entries(&home).is_empty(),
        "next sync's P1 swept the failed staging"
    );
}

#[test]
fn snapshot_expired_restarts_transparently_once() {
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("errors/snapshot-expired.json"));
    // RM-3: the restart re-requests the export from the checkpoint —
    // the fixture tape's recorded requests prove the sequence restarted.
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("populated/export-page-02.json"));
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    let report = run(&home, &mut source).unwrap();
    assert_eq!(report.records, 45, "the restarted export is complete");
    assert_eq!(report.checkpoint, "checkpoint-populated");
    // Only the restarted sequence was promoted: exactly two page files.
    let pages = fs::read_dir(
        home.path()
            .join("receipts")
            .join(&report.receipt_id)
            .join("pages"),
    )
    .unwrap()
    .count();
    assert_eq!(pages, 2, "the discarded first attempt left no page");
}

#[test]
fn a_second_snapshot_expiry_fails_the_sync() {
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("errors/snapshot-expired.json"));
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("errors/snapshot-expired.json"));
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(
        err.exit_class(),
        ExitClass::Source,
        "RM-3: second expiry is exit 3"
    );
    assert!(err.message().contains("snapshot_expired"));
    assert!(state(&home).is_none());
}

#[test]
fn checkpoint_expired_is_a_conflict() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();

    // RM-4: the stored checkpoint is no longer usable.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("errors/checkpoint-expired.json"));
    let err = run(&home, &mut delta).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);
    assert_eq!(
        state(&home).unwrap().checkpoint,
        "checkpoint-populated",
        "the stored checkpoint is untouched"
    );
}

#[test]
fn epoch_change_requires_a_separate_home() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();

    // A delta answering the stored checkpoint but reporting a different
    // epoch — a new history generation (RM-4).
    let mut delta = FixtureSource::new();
    delta.push_export_doc(delta_doc("checkpoint-populated", "cp-x", 46, |page| {
        page["store_epoch"] = serde_json::json!("epoch-2");
    }));
    let err = run(&home, &mut delta).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);
    assert!(err.message().contains("separate home"));
    assert_eq!(state(&home).unwrap().checkpoint, "checkpoint-populated");
}

#[test]
fn unknown_protocol_version_is_a_schema_violation() {
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("errors/unknown-version.json"));
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(
        err.exit_class(),
        ExitClass::Usage,
        "RM-5: unsupported protocol is exit 2"
    );
    assert!(state(&home).is_none());
}

#[test]
fn tampered_record_digest_is_a_conflict() {
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    // RM-6: a body whose bytes do not match body_sha256.
    source.push_export_doc(doc("errors/tampered-body.json"));
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);
    assert!(state(&home).is_none());
}

#[test]
fn redelivered_identity_with_new_digest_is_a_conflict() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();

    // RM-7: a delta redelivers finding-a@r1 with different content.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(delta_doc("checkpoint-populated", "cp-evil", 46, |page| {
        let populated: serde_json::Value =
            serde_json::from_slice(&doc("populated/export-page-01.json")).unwrap();
        let mut record = populated["envelope"]["result"]["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["source_id"] == "finding-a" && r["revision"] == "r1")
            .unwrap()
            .clone();
        let mut body: serde_json::Value =
            serde_json::from_str(record["body_json"].as_str().unwrap()).unwrap();
        body["assertion"] = serde_json::json!({"kind": "observed"});
        body["source_refs"] = serde_json::json!([]);
        let body_text = serde_json::to_string(&body).unwrap();
        record["body_sha256"] = serde_json::json!(rui::protocol::sha256(body_text.as_bytes()));
        record["body_json"] = serde_json::json!(body_text);
        record["change_seq"] = serde_json::json!(41);
        page["entities"] = serde_json::json!([record]);
        page["links"] = serde_json::json!([]);
    }));
    let err = run(&home, &mut delta).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict, "RM-7");
    assert_eq!(state(&home).unwrap().checkpoint, "checkpoint-populated");
}

#[test]
fn dangling_endpoint_is_a_malformed_export() {
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();

    // RM-8: the delta link points at a revision that is neither stored
    // nor declared absent.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(delta_doc("checkpoint-populated", "cp-dangle", 46, |page| {
        let mut link = page["links"][0].clone();
        let mut body: serde_json::Value =
            serde_json::from_str(link["body_json"].as_str().unwrap()).unwrap();
        body["to"] = serde_json::json!({"source_id": "ghost", "revision": "r9"});
        let body_text = serde_json::to_string(&body).unwrap();
        link["body_sha256"] = serde_json::json!(rui::protocol::sha256(body_text.as_bytes()));
        link["body_json"] = serde_json::json!(body_text);
        page["links"] = serde_json::json!([link]);
    }));
    let err = run(&home, &mut delta).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage, "RM-8 is schema, exit 2");
    assert!(err.message().contains("ghost"));
    assert_eq!(state(&home).unwrap().checkpoint, "checkpoint-populated");
}

#[test]
fn artifact_fetch_failure_is_a_source_error() {
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("populated/export-page-02.json"));
    // RM-11: declared available but the fetch itself fails.
    source.push_artifact(
        "observations",
        doc("errors/artifact-unavailable.json"),
        Vec::new(),
    );
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Source);
    assert!(state(&home).is_none());
    // The uncommitted receipts stay durable but unreferenced (spec).
    assert_eq!(receipt_dirs(&home).len(), 1);
}

#[test]
fn artifact_bytes_failing_digest_verification_is_a_conflict() {
    let (_dir, home) = init_home();
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("populated/export-page-02.json"));
    // RM-12: the fetch answers but the bytes do not hash to the
    // descriptor — same declared length so the digest check fires, not
    // the length check.
    let payload = fs::read(fixture_dir().join("artifacts/observations.json")).unwrap();
    let mut wrong = payload.clone();
    wrong[0] ^= 0xff;
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        wrong,
    );
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Conflict);
    assert!(state(&home).is_none());
    assert!(
        fs::read_dir(home.path().join("objects/sha256"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn declared_oversize_artifact_is_a_contract_violation() {
    let (_dir, home) = init_home();
    // RM-10: the 8 MiB cap is contractual — a descriptor declaring more
    // is a bound violation (exit 2), not a fetch.
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(mutated_doc("populated/export-page-02.json", |doc| {
        // Make the unavailable raw-log look fetchable but oversized.
        let a = &mut doc["envelope"]["result"]["artifacts"][0];
        a["availability"] = serde_json::json!("available");
        a["byte_length"] = serde_json::json!(9 * 1024 * 1024);
    }));
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    assert!(state(&home).is_none());
}

#[test]
fn an_unavailable_descriptor_declaring_oversize_is_still_a_violation() {
    let (_dir, home) = init_home();
    // RM-10 binds every descriptor: wire validation exempts
    // non-available declarations from the cap, but the contract does
    // not — an unavailable descriptor declaring >8 MiB is still a
    // bound violation, never coverage.
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(mutated_doc("populated/export-page-02.json", |doc| {
        doc["envelope"]["result"]["artifacts"][0]["byte_length"] =
            serde_json::json!(9 * 1024 * 1024);
    }));
    // `observations` sorts before `raw-log`, so it fetches first.
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    assert!(err.message().contains("exceeding"));
    assert!(state(&home).is_none());
}

#[test]
fn configured_limits_abort_without_publishing() {
    // RM-13: each configured bound aborts with `limit_exceeded` and
    // nothing commits.
    let cases: Vec<(&str, Limits)> = vec![
        (
            "records_per_export",
            Limits {
                records_per_export: 30,
                ..Limits::default()
            },
        ),
        (
            "export_json_bytes",
            Limits {
                export_json_bytes: 1,
                ..Limits::default()
            },
        ),
        (
            "artifact_bytes_per_sync",
            Limits {
                artifact_bytes_per_sync: 100,
                ..Limits::default()
            },
        ),
    ];
    for (name, limits) in cases {
        let (_dir, home) = init_home();
        let mut source = populated_source();
        let err = sync::sync(&home, &mut source, &limits).unwrap_err();
        assert_eq!(err.exit_class(), ExitClass::Usage, "{name}");
        assert!(
            err.message().contains("limit_exceeded") && err.message().contains(name),
            "{name}: {}",
            err.message()
        );
        assert!(state(&home).is_none(), "{name} published nothing");
    }
}

/// A fixture source that records the per-call deadline each adapter
/// method receives and can force a timeout, proving the configured
/// budget reaches the boundary rather than being silently dropped.
struct RecordingSource {
    inner: FixtureSource,
    export_timeouts: Vec<Duration>,
    artifact_timeouts: Vec<Duration>,
    timeout_on_export: bool,
}

impl RecordingSource {
    fn new(inner: FixtureSource) -> Self {
        Self {
            inner,
            export_timeouts: Vec::new(),
            artifact_timeouts: Vec::new(),
            timeout_on_export: false,
        }
    }
}

impl EvidenceSource for RecordingSource {
    fn export_page(
        &mut self,
        request: &ExportRequest,
        timeout: Duration,
    ) -> Result<FetchedPage, SourceError> {
        self.export_timeouts.push(timeout);
        if self.timeout_on_export {
            return Err(SourceError::Timeout("forced export timeout".to_string()));
        }
        self.inner.export_page(request, timeout)
    }

    fn fetch_artifact(
        &mut self,
        request: &ArtifactRequest,
        timeout: Duration,
    ) -> Result<Vec<u8>, SourceError> {
        self.artifact_timeouts.push(timeout);
        self.inner.fetch_artifact(request, timeout)
    }
}

#[test]
fn configured_source_call_timeout_reaches_both_adapter_calls() {
    let (_dir, home) = init_home();
    let limits = Limits {
        source_call_timeout: Duration::from_secs(5),
        ..Limits::default()
    };
    let mut source = RecordingSource::new(populated_source());
    sync::sync(&home, &mut source, &limits).unwrap();
    assert!(!source.export_timeouts.is_empty());
    assert!(
        source
            .export_timeouts
            .iter()
            .all(|t| *t == Duration::from_secs(5))
    );
    assert_eq!(source.artifact_timeouts, vec![Duration::from_secs(5)]);

    // The default configuration passes the documented 30 s budget.
    let (_dir, home) = init_home();
    let mut source = RecordingSource::new(populated_source());
    sync::sync(&home, &mut source, &Limits::default()).unwrap();
    assert!(
        source
            .export_timeouts
            .iter()
            .all(|t| *t == Duration::from_secs(30))
    );
    assert_eq!(source.artifact_timeouts, vec![Duration::from_secs(30)]);
}

#[test]
fn adapter_timeout_is_a_source_failure_not_a_sync_limit() {
    let (_dir, home) = init_home();
    let mut source = RecordingSource::new(populated_source());
    source.timeout_on_export = true;
    let err = sync::sync(&home, &mut source, &Limits::default()).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Source);
    assert_eq!(err.exit_code(), 3);
    assert!(state(&home).is_none());
}

#[test]
fn sync_deadline_is_a_limit_not_a_timeout() {
    let (_dir, home) = init_home();
    let limits = Limits {
        sync_deadline: std::time::Duration::from_nanos(1),
        ..Limits::default()
    };
    let mut source = populated_source();
    // A ~zero deadline trips before or during the fetch — either way the
    // classification is limit_exceeded (exit 2), never a source timeout.
    let err = sync::sync(&home, &mut source, &limits).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    assert!(err.message().contains("sync_deadline_secs"));
}

#[test]
fn a_malformed_staging_entry_is_a_store_error_before_sync() {
    // RM-14 plus the P0 layout rule: a regular file standing where
    // `staging/` should be makes home.validate() reject the home as
    // malformed, before the lock, staging or store phases run. Fails
    // every uid, root included — no permission bits involved.
    let (_dir, home) = init_home();
    fs::remove_dir_all(home.path().join("staging")).unwrap();
    fs::write(home.path().join("staging"), b"not a directory").unwrap();
    let mut source = populated_source();
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
    // The message names the offending layout entry, distinguishing the
    // P0 layout rejection from a staging-phase create/write failure.
    assert!(
        err.message().contains("not a directory"),
        "{}",
        err.message()
    );
    assert!(err.message().contains("staging"), "{}", err.message());
    // P0 ran before anything published: the graph layout is still valid,
    // so the known-absent state is observable (None, not unknown).
    assert!(state(&home).is_none(), "malformed home published nothing");
}

/// A fixture source that breaks its own staging dir on the first fetch,
/// so the P2 `write_page` boundary — not `Home::validate` — sees the
/// fault. The home itself stays valid.
struct BreakPagesSource {
    inner: FixtureSource,
    staging_root: PathBuf,
    broken: bool,
}

impl BreakPagesSource {
    fn new(inner: FixtureSource, home: &Home) -> Self {
        Self {
            inner,
            staging_root: home.path().join("staging"),
            broken: false,
        }
    }
}

impl EvidenceSource for BreakPagesSource {
    fn export_page(
        &mut self,
        request: &ExportRequest,
        timeout: Duration,
    ) -> Result<FetchedPage, SourceError> {
        if !self.broken {
            self.broken = true;
            let dir = fs::read_dir(&self.staging_root)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            // Replace the live `pages/` directory with a regular file:
            // the next `write_page` fails at the staging boundary.
            fs::remove_dir(dir.join("pages")).unwrap();
            fs::write(dir.join("pages"), b"not a directory").unwrap();
        }
        self.inner.export_page(request, timeout)
    }

    fn fetch_artifact(
        &mut self,
        request: &ArtifactRequest,
        timeout: Duration,
    ) -> Result<Vec<u8>, SourceError> {
        self.inner.fetch_artifact(request, timeout)
    }
}

#[test]
fn a_malformed_graph_entry_is_a_store_error_before_sync() {
    // RM-14 plus the P0 layout rule: `graph/` replaced by a regular
    // file is rejected by home.validate() as malformed, before
    // GraphStore::open runs.
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();

    fs::remove_dir_all(home.path().join("graph")).unwrap();
    fs::write(home.path().join("graph"), b"not a store").unwrap();
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retry/delta-after-checkpoint.json"));
    let err = run(&home, &mut delta).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
    assert!(
        err.message().contains("not a directory"),
        "{}",
        err.message()
    );
    assert!(err.message().contains("graph"), "{}", err.message());
    // No state assertion: the corrupted home's graph is unreadable, so
    // the published state is unknown, not known-empty.
}

#[test]
fn a_staging_write_fault_is_a_store_error() {
    // RM-14: a filesystem fault after a valid home and a live staging
    // dir surfaces at the P2 `write_page` boundary — exit 4 and nothing
    // published. The home stays well-formed, so this is not the
    // `Home::validate` short-circuit.
    let (_dir, home) = init_home();
    let mut source = BreakPagesSource::new(populated_source(), &home);
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
    assert!(
        err.message().contains("pages/0000.json"),
        "the fault must surface at the staging write, not home validation: {}",
        err.message()
    );
    assert!(state(&home).is_none(), "nothing committed");
}

#[test]
fn a_store_open_fault_is_a_store_error_and_prior_state_survives() {
    // RM-14 at the store-open boundary: with a valid home, sync reaches
    // `GraphStore::open`, and a held writer makes that open fail busy.
    // The failed run publishes nothing and the prior checkpoint and
    // ledger stay intact.
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();
    let before_state = state(&home).unwrap();
    let before_ledger = open(&home).ledger_rows().unwrap();
    assert_eq!(before_ledger.len(), 45);

    let held = open(&home);
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retry/delta-after-checkpoint.json"));
    let err = run(&home, &mut delta).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
    assert!(
        err.message().contains("graph store already open"),
        "the fault must surface at GraphStore::open, not home validation: {}",
        err.message()
    );
    drop(held);

    assert_eq!(state(&home).unwrap(), before_state);
    assert_eq!(open(&home).ledger_rows().unwrap(), before_ledger);
}

#[cfg(unix)]
#[test]
fn a_receipt_promotion_io_failure_is_a_store_error() {
    use std::os::unix::fs::PermissionsExt;
    // RM-14: receipts/ read-only makes the P2 promote_pages rename
    // fail — a store error (exit 4), staging retained for diagnosis,
    // nothing published.
    let (_dir, home) = init_home();
    let receipts = home.path().join("receipts");
    fs::set_permissions(&receipts, fs::Permissions::from_mode(0o555)).unwrap();
    let mut source = populated_source();
    let err = run(&home, &mut source).unwrap_err();
    fs::set_permissions(&receipts, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
    assert!(state(&home).is_none(), "nothing published");
    assert!(
        !staging_entries(&home).is_empty(),
        "failed-sync staging is kept for diagnosis"
    );
}

#[cfg(unix)]
#[test]
fn an_artifact_rename_io_failure_is_a_store_error() {
    use std::os::unix::fs::PermissionsExt;
    // RM-14: objects/sha256 read-only makes the P3 artifact rename fail
    // after a successful fetch and digest verification — a store error,
    // nothing published, staging retained.
    let (_dir, home) = init_home();
    let objects = home.path().join("objects").join("sha256");
    fs::set_permissions(&objects, fs::Permissions::from_mode(0o555)).unwrap();
    let mut source = populated_source();
    let err = run(&home, &mut source).unwrap_err();
    fs::set_permissions(&objects, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
    assert!(state(&home).is_none(), "nothing published");
    assert!(
        !staging_entries(&home).is_empty(),
        "failed-sync staging is kept for diagnosis"
    );
}

#[test]
fn graph_store_open_on_a_non_store_path_is_a_store_error() {
    // The generic mapping: the store engine rejecting a path is a store
    // failure (exit 4), never a success or an empty read.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph");
    fs::write(&path, b"not a store").unwrap();
    let err = match GraphStore::open(&path) {
        Ok(_) => panic!("a non-store path must not open"),
        Err(err) => err,
    };
    assert_eq!(err.exit_class(), ExitClass::Store);
    assert_eq!(err.exit_code(), 4);
}

#[test]
fn a_commit_abort_rolls_back_the_transaction() {
    // RM-15: a mid-transaction abort rolls the whole commit back — the
    // sync fails as a store error and the prior checkpoint stands.
    let (_dir, home) = init_home();
    let mut source = populated_source();
    run(&home, &mut source).unwrap();
    assert_eq!(state(&home).unwrap().checkpoint, "checkpoint-populated");

    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retry/delta-after-checkpoint.json"));
    let err = sync::sync_crash_at(
        &home,
        &mut delta,
        &Limits::default(),
        CrashPoint::CommitAbort(1),
    )
    .unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Store);

    // Nothing from the delta published: the checkpoint, record count
    // and current reads are exactly the pre-commit state.
    let state = state(&home).unwrap();
    assert_eq!(state.checkpoint, "checkpoint-populated");
    assert_eq!(state.record_count, 45);
    let store = open(&home);
    assert_eq!(store.ledger_rows().unwrap().len(), 45);
    drop(store);

    // The delta itself was not the problem: a clean rerun commits it.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retry/delta-after-checkpoint.json"));
    let report = run(&home, &mut delta).unwrap();
    assert_eq!(report.checkpoint, "checkpoint-delta");
}

// --- kill rows: crash injection -------------------------------------------

/// Run a crashing sync, silencing the expected panic. The hook is
/// process-global, so take it under a mutex — parallel tests must not
/// strand a silent hook.
fn crash(home: &Home, source: &mut dyn EvidenceSource, at: CrashPoint) {
    static HOOK_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = HOOK_LOCK.lock().unwrap();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        sync::sync_crash_at(home, source, &Limits::default(), at)
    }));
    std::panic::set_hook(prev);
    assert!(result.is_err(), "the crash injection did not fire");
}

#[test]
fn a_crash_mid_fetch_leaves_orphans_the_next_sync_sweeps() {
    let (_dir, home) = init_home();
    // RM-16: killed during P2 — orphan staging, nothing published.
    let mut source = populated_source();
    crash(&home, &mut source, CrashPoint::DuringFetch(1));

    assert_eq!(staging_entries(&home).len(), 1, "orphan staging remains");
    assert!(state(&home).is_none());

    // The next sync's P1 sweeps the orphan and completes cleanly.
    let mut source = populated_source();
    let report = run(&home, &mut source).unwrap();
    assert_eq!(report.records, 45);
    assert!(staging_entries(&home).is_empty(), "orphan swept by P1");
    assert_eq!(state(&home).unwrap().checkpoint, "checkpoint-populated");
}

#[test]
fn a_crash_before_commit_leaves_durable_but_unpublished_artifacts() {
    let (_dir, home) = init_home();
    // RM-16 at the commit boundary: receipts and objects are durable,
    // the checkpoint is not.
    let mut source = populated_source();
    crash(&home, &mut source, CrashPoint::BeforeCommit);

    assert_eq!(receipt_dirs(&home).len(), 1, "receipts promoted pre-commit");
    assert!(
        fs::read_dir(home.path().join("objects/sha256"))
            .unwrap()
            .count()
            == 1,
        "the artifact object is durable"
    );
    assert!(state(&home).is_none(), "nothing committed");

    let mut source = populated_source();
    run(&home, &mut source).unwrap();
    // The re-stored artifact was idempotent — still exactly one object.
    assert_eq!(
        fs::read_dir(home.path().join("objects/sha256"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn a_crash_mid_artifacts_leaves_promoted_receipts_but_no_state() {
    // RM-16 inside P3: receipts are already durable, artifact fetches
    // stop mid-phase, and nothing is committed.
    let (_dir, home) = init_home();
    let mut source = populated_source();
    crash(&home, &mut source, CrashPoint::DuringArtifacts(0));

    assert_eq!(receipt_dirs(&home).len(), 1, "receipts promoted at P2 end");
    assert!(
        fs::read_dir(home.path().join("objects/sha256"))
            .unwrap()
            .count()
            == 0,
        "the crash fired before any artifact store"
    );
    assert!(state(&home).is_none(), "nothing committed");

    // The rerun refetches and commits cleanly.
    let mut source = populated_source();
    let report = run(&home, &mut source).unwrap();
    assert_eq!(report.artifacts, 1);
    assert_eq!(state(&home).unwrap().checkpoint, "checkpoint-populated");
}

#[test]
fn a_crash_after_commit_loses_only_the_report() {
    let (_dir, home) = init_home();
    // RM-17: the caller sees nothing, but the checkpoint, receipts and
    // batch are all committed.
    let mut source = populated_source();
    crash(&home, &mut source, CrashPoint::AfterCommit);

    let store = open(&home);
    let state = store.source_state().unwrap().unwrap();
    assert_eq!(state.checkpoint, "checkpoint-populated");
    assert_eq!(state.record_count, 45);
    let receipts = receipt_dirs(&home);
    assert_eq!(
        receipts,
        vec![state.receipt_id.clone().unwrap()],
        "the committed receipt_id names the durable pages"
    );
    drop(store);

    // Re-running resumes from the committed checkpoint — a no-op delta,
    // never a refetch of the committed range.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(delta_doc("checkpoint-populated", "cp-resume", 46, |page| {
        page["entities"] = serde_json::json!([]);
        page["links"] = serde_json::json!([]);
    }));
    let report = run(&home, &mut delta).unwrap();
    assert!(report.unchanged);
}

#[test]
fn a_mid_sequence_snapshot_drift_is_a_schema_violation() {
    let (_dir, home) = init_home();
    // RM-5/RM-19: every page pins the same snapshot — per-page rules
    // cannot see cross-page drift; the sequence check must. Envelope
    // `as_of` tracks snapshot_seq (envelope validation requires it).
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(mutated_doc("populated/export-page-02.json", |doc| {
        doc["envelope"]["result"]["snapshot_seq"] = serde_json::json!(46);
        doc["envelope"]["as_of"] = serde_json::json!(46);
    }));
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    // The rejected sequence dies in staging — no unreferenced receipts.
    assert!(receipt_dirs(&home).is_empty());
    assert!(state(&home).is_none());
}

#[test]
fn a_page_sequence_without_a_terminal_checkpoint_is_invalid() {
    let (_dir, home) = init_home();
    // RM-22: a page carrying neither token ends the sequence malformed.
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(mutated_doc("populated/export-page-02.json", |doc| {
        let page = &mut doc["envelope"]["result"];
        page["checkpoint"] = serde_json::Value::Null;
    }));
    let err = run(&home, &mut source).unwrap_err();
    assert_eq!(err.exit_class(), ExitClass::Usage);
    assert!(state(&home).is_none());
}

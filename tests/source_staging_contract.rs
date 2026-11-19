//! Contract test: the fixture EvidenceSource, staging writer and
//! artifact object store exercised the way the sync engine will drive
//! them (issue #16 acceptance criteria).

use rui::home::Home;
use rui::objects::store_artifact;
use rui::protocol::{ArtifactRequest, ExportRequest, ProtocolVersion, sha256};
use rui::source::{EvidenceSource, FixtureSource, SourceError};
use rui::staging::{StagingDir, SyncId};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

fn doc(rel: &str) -> Vec<u8> {
    fs::read(fixture_dir().join(rel)).unwrap()
}

fn populated_source() -> FixtureSource {
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("populated/export-page-02.json"));
    source
}

fn request(limit: u16, cursor: Option<String>) -> ExportRequest {
    ExportRequest {
        protocol_version: ProtocolVersion::V1,
        after: None,
        cursor,
        limit,
    }
}

#[test]
fn fetch_then_stage_then_promote_reproduces_the_p2_pipeline() {
    // Drive the pipeline against a real home layout — `Home::init`
    // owns the staging/receipts/objects roots this code assumes.
    let dir = tempfile::tempdir().unwrap();
    let home = Home::resolve(Some(dir.path().join("home")), None, None, None).unwrap();
    home.init().unwrap();
    let staging_root = home.path().join("staging");
    let receipts_root = home.path().join("receipts");
    let objects_root = home.path().join("objects/sha256");
    let sync_id = SyncId::generate();
    let staging = StagingDir::create(&staging_root, &sync_id).unwrap();

    // P2: every fetched page exists under staging/<sync-id>/ before its
    // batch validation begins (AC: staged pages survive a crash between
    // fetch and validation).
    let mut source = populated_source();
    let mut pages = Vec::new();
    let mut req = request(100, None);
    loop {
        let fetched = source.export_page(&req, Duration::from_secs(30)).unwrap();
        let path = staging.write_page(pages.len(), &fetched.raw).unwrap();
        assert_eq!(fs::read(&path).unwrap(), fetched.raw);
        let finished = fetched.page.checkpoint.is_some();
        req = request(100, fetched.page.next_cursor.clone());
        pages.push(fetched);
        if finished {
            break;
        }
    }
    assert_eq!(pages.len(), 2);
    // Snapshot pinning: the two pages share one snapshot_seq, and the
    // sequence passes wire validation (pinning, final-page checkpoint).
    assert_eq!(pages[0].page.snapshot_seq, pages[1].page.snapshot_seq);
    let sequence: Vec<rui::protocol::ExportPage> = pages.iter().map(|f| f.page.clone()).collect();
    rui::protocol::validate_page_sequence(&request(100, None), &sequence).unwrap();

    // End of P2: promote the page set to durable receipts.
    let receipt_pages = staging.promote_pages(&receipts_root).unwrap();
    assert_eq!(fs::read_dir(&receipt_pages).unwrap().count(), 2);

    // P3: fetch an available artifact and store it digest-verified.
    let descriptor = pages[0]
        .page
        .artifacts
        .iter()
        .find(|a| a.availability == rui::protocol::Availability::Available)
        .expect("populated fixture carries an available artifact");
    let payload = fs::read(fixture_dir().join("artifacts/observations.json")).unwrap();
    let mut artifacts = FixtureSource::new();
    artifacts.push_artifact(
        descriptor.artifact_id.clone(),
        doc("artifacts/fetch-observations.json"),
        payload.clone(),
    );
    let bytes = artifacts
        .fetch_artifact(
            &ArtifactRequest {
                protocol_version: ProtocolVersion::V1,
                artifact_id: descriptor.artifact_id.clone(),
                sha256: descriptor.sha256.clone(),
            },
            Duration::from_secs(30),
        )
        .unwrap();
    let object = store_artifact(&objects_root, &staging.tmp_dir(), descriptor, &bytes).unwrap();
    assert_eq!(fs::read(&object).unwrap(), payload);
    assert_eq!(
        object.file_name().unwrap().to_str().unwrap(),
        descriptor.sha256
    );

    // P6: staging is removed on success.
    staging.cleanup().unwrap();
    assert_eq!(fs::read_dir(&staging_root).unwrap().count(), 0);
}

#[test]
fn absent_descriptor_is_distinct_from_valid_and_tampered() {
    // Absent: the producer answered artifact_unavailable — a Protocol
    // error, not payload bytes (AC: absent vs valid vs invalid).
    let mut source = FixtureSource::new();
    source.push_artifact(
        "observations",
        doc("errors/artifact-unavailable.json"),
        Vec::new(),
    );
    let err = source
        .fetch_artifact(
            &ArtifactRequest {
                protocol_version: ProtocolVersion::V1,
                artifact_id: "observations".to_string(),
                sha256: "x".to_string(),
            },
            Duration::from_secs(30),
        )
        .unwrap_err();
    assert!(matches!(err, SourceError::Protocol(_)));

    // Invalid: fetched bytes fail the descriptor digest check — nothing
    // is published under objects/.
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let tmp = dir.path().join("tmp");
    fs::create_dir_all(&objects).unwrap();
    fs::create_dir_all(&tmp).unwrap();
    let valid = fs::read(fixture_dir().join("artifacts/observations.json")).unwrap();
    let mut descriptor = rui::protocol::ArtifactDescriptor {
        artifact_id: "observations".to_string(),
        identity: rui::protocol::ArtifactIdentity {
            installation_id: "i".to_string(),
            store_epoch: "e".to_string(),
            source_id: "s".to_string(),
            revision: "r1".to_string(),
            revision_seq: 1,
        },
        sha256: sha256(&valid),
        byte_length: valid.len() as u64,
        media_type: "application/json".to_string(),
        availability: rui::protocol::Availability::Available,
    };
    descriptor.sha256 = "f".repeat(64);
    let err = store_artifact(&objects, &tmp, &descriptor, &valid).unwrap_err();
    assert_eq!(err.exit_code(), 5);
    assert_eq!(fs::read_dir(&objects).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
}

#[test]
fn failed_validation_preserves_staged_pages_for_diagnosis() {
    // AC: validation failure preserves staging/<sync-id>/ with all
    // staged pages. Deletion is the caller's explicit choice (cleanup
    // or the next P1 sweep) — never implicit.
    let dir = tempfile::tempdir().unwrap();
    let staging_root = dir.path().join("staging");
    fs::create_dir_all(&staging_root).unwrap();
    let sync_id = SyncId::generate();
    let staging = StagingDir::create(&staging_root, &sync_id).unwrap();
    staging.write_page(0, b"page-a").unwrap();
    staging.write_page(1, b"page-b").unwrap();
    // Validation fails: the handle is dropped without cleanup.
    let staging_dir = staging.path().to_path_buf();
    drop(staging);
    assert_eq!(
        fs::read(staging_dir.join("pages/0000.json")).unwrap(),
        b"page-a"
    );
    assert_eq!(
        fs::read(staging_dir.join("pages/0001.json")).unwrap(),
        b"page-b"
    );
    // ...and it stays until an explicit cleanup or the next P1 sweep.
    StagingDir::sweep_orphans(&staging_root, None).unwrap();
    assert!(!staging_dir.exists());
}

#[test]
fn orphan_staging_is_swept_at_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let staging_root = dir.path().join("staging");
    fs::create_dir_all(&staging_root).unwrap();
    // A dead sync's leftovers.
    let dead = StagingDir::create(&staging_root, &SyncId::generate()).unwrap();
    dead.write_page(0, b"stale").unwrap();
    let dead_path = dead.path().to_path_buf();
    drop(dead);

    let live_id = SyncId::generate();
    let _live = StagingDir::create(&staging_root, &live_id).unwrap();
    StagingDir::sweep_orphans(&staging_root, Some(&live_id)).unwrap();
    assert!(!dead_path.exists());
    assert!(staging_root.join(live_id.as_str()).exists());
}

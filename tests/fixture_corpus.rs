//! Drives the synthetic `rui-evidence/1` fixture corpus through the wire
//! types. `manifest.json` declares every fixture file, its literal sha256,
//! and the expected accept / typed-error / rejection outcome; the suite
//! fails if the manifest is missing, an entry is malformed, a file is
//! unlisted, or a digest does not match the bytes on disk.

use rui::protocol::*;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    manifest_version: String,
    protocol_version: String,
    #[serde(default)]
    generated_by: Option<String>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    kind: Kind,
    shape: Shape,
    description: String,
    files: Vec<FileEntry>,
    #[serde(default)]
    payload: Option<FileEntry>,
    expect: Expect,
    #[serde(default)]
    coverage: Vec<String>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Export,
    Artifact,
    Page,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Shape {
    RequestEnvelope,
    Envelope,
    Page,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileEntry {
    path: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
enum Expect {
    Accept,
    Error { code: ErrorCode },
    Reject { error: String },
}

fn load_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    let manifest: Manifest = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if manifest.manifest_version != "rui-fixtures/1" {
        return Err("unknown manifest_version".into());
    }
    if manifest.protocol_version != PROTOCOL {
        return Err("protocol_version mismatch".into());
    }
    if manifest.generated_by.as_deref() != Some("cargo run --example gen_fixtures") {
        return Err("manifest is not marked as generator output".into());
    }
    let mut ids = BTreeSet::new();
    for case in &manifest.cases {
        if case.id.trim().is_empty() || !ids.insert(case.id.as_str()) {
            return Err(format!("missing or duplicate case id {:?}", case.id));
        }
        if case.description.trim().is_empty() {
            return Err(format!("case {} has no description", case.id));
        }
        if case.files.is_empty() || case.coverage.is_empty() {
            return Err(format!("case {} lists no files or no coverage", case.id));
        }
    }
    Ok(manifest)
}

fn disk_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().unwrap() != "manifest.json" {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn digest_of(path: &Path) -> String {
    sha256(&fs::read(path).unwrap())
}

fn check_manifest(manifest: &Manifest, dir: &Path) -> Result<(), String> {
    let mut listed = BTreeSet::new();
    for case in &manifest.cases {
        for entry in case.files.iter().chain(case.payload.iter()) {
            let path = dir.join(&entry.path);
            if !path.is_file() {
                return Err(format!("{} lists missing file {}", case.id, entry.path));
            }
            if !listed.insert(entry.path.clone()) {
                return Err(format!("{} listed twice", entry.path));
            }
            if digest_of(&path) != entry.sha256 {
                return Err(format!("{} digest mismatch for {}", case.id, entry.path));
            }
        }
    }
    for path in disk_files(dir) {
        let rel = path
            .strip_prefix(dir)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if !listed.contains(&rel) {
            return Err(format!("{rel} is not listed in the manifest"));
        }
    }
    Ok(())
}

fn decode_doc(bytes: &[u8]) -> (serde_json::Value, serde_json::Value) {
    let doc: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let request = doc["request"].clone();
    let envelope = doc["envelope"].clone();
    assert!(doc.get("request").is_some() && doc.get("envelope").is_some());
    (request, envelope)
}

fn run_export_doc(
    bytes: &[u8],
) -> (
    ExportRequest,
    Result<QueryEnvelope<ExportPage>, ValidationError>,
) {
    let (request, envelope) = decode_doc(bytes);
    let request: ExportRequest = serde_json::from_value(request).unwrap();
    let result = decode_and_validate_export(
        serde_json::to_string(&envelope).unwrap().as_bytes(),
        &request,
    );
    (request, result)
}

fn run_case(manifest_dir: &Path, case: &Case) {
    match (&case.expect, &case.shape) {
        (Expect::Accept, &Shape::RequestEnvelope) if case.kind == Kind::Export => {
            let mut pages: Vec<ExportPage> = Vec::new();
            let mut request = None;
            for (index, entry) in case.files.iter().enumerate() {
                let bytes = fs::read(manifest_dir.join(&entry.path)).unwrap();
                let (req, result) = run_export_doc(&bytes);
                let envelope = result.unwrap_or_else(|e| panic!("{}: {e:?}", case.id));
                assert_eq!(envelope.status, QueryStatus::Accepted, "{}", case.id);
                if index > 0 {
                    // A continuation request must chain to the preceding
                    // page's next_cursor, not just reuse the first request.
                    assert_eq!(
                        req.cursor.as_deref(),
                        pages[index - 1].next_cursor.as_deref(),
                        "{}: page {} request cursor does not chain",
                        case.id,
                        index + 1
                    );
                }
                request.get_or_insert(req);
                pages.push(envelope.result.unwrap());
            }
            validate_page_sequence(&request.unwrap(), &pages)
                .unwrap_or_else(|e| panic!("{}: sequence {e:?}", case.id));
        }
        (Expect::Accept, &Shape::RequestEnvelope) if case.kind == Kind::Artifact => {
            assert_eq!(case.files.len(), 1, "{}", case.id);
            let bytes = fs::read(manifest_dir.join(&case.files[0].path)).unwrap();
            let (request, envelope) = decode_doc(&bytes);
            let request: ArtifactRequest = serde_json::from_value(request).unwrap();
            let envelope =
                decode_artifact_envelope(serde_json::to_string(&envelope).unwrap().as_bytes())
                    .unwrap_or_else(|e| panic!("{}: {e:?}", case.id));
            assert_eq!(envelope.status, QueryStatus::Accepted, "{}", case.id);
            let payload = case.payload.as_ref().expect("artifact case needs payload");
            let payload_bytes = fs::read(manifest_dir.join(&payload.path)).unwrap();
            let result = envelope.result.unwrap();
            validate_artifact_result(&request, &result.descriptor, &result, &payload_bytes)
                .unwrap_or_else(|e| panic!("{}: {e:?}", case.id));
        }
        (Expect::Error { code }, &Shape::Envelope) => {
            assert_eq!(case.files.len(), 1, "{}", case.id);
            let bytes = fs::read(manifest_dir.join(&case.files[0].path)).unwrap();
            let (envelope_status, reason_code) = match case.kind {
                Kind::Export => {
                    let e = decode_export_envelope(&bytes)
                        .unwrap_or_else(|e| panic!("{}: {e:?}", case.id));
                    (e.status, e.reason.map(|r| r.code))
                }
                Kind::Artifact => {
                    let e = decode_artifact_envelope(&bytes)
                        .unwrap_or_else(|e| panic!("{}: {e:?}", case.id));
                    (e.status, e.reason.map(|r| r.code))
                }
                Kind::Page => panic!("{}: envelope shape cannot carry kind page", case.id),
            };
            assert_eq!(envelope_status, QueryStatus::Error, "{}", case.id);
            assert_eq!(reason_code, Some(*code), "{}", case.id);
        }
        (Expect::Reject { error }, shape) => {
            assert_eq!(case.files.len(), 1, "{}", case.id);
            let bytes = fs::read(manifest_dir.join(&case.files[0].path)).unwrap();
            let err = match shape {
                Shape::Page => decode_page(&bytes).err().map(|e| format!("{e:?}")),
                Shape::RequestEnvelope => run_export_doc(&bytes).1.err().map(|e| format!("{e:?}")),
                Shape::Envelope => decode_export_envelope(&bytes)
                    .err()
                    .map(|e| format!("{e:?}")),
            };
            assert_eq!(err.as_deref(), Some(error.as_str()), "{}", case.id);
        }
        _ => panic!("{}: inconsistent kind/shape/expect", case.id),
    }
}

#[test]
fn fixture_corpus_matches_manifest() {
    let manifest_dir = dir();
    let bytes = fs::read(manifest_dir.join("manifest.json")).expect("manifest.json missing");
    let manifest = load_manifest(&bytes).expect("manifest is invalid");
    check_manifest(&manifest, &manifest_dir).expect("manifest does not match the files on disk");
    for case in &manifest.cases {
        run_case(&manifest_dir, case);
    }
}

/// Every JsonPointer source_ref must resolve into the artifact payload it
/// names, and every ByteRange must fit inside it: the corpus would otherwise
/// accept records whose evidence locators point outside the payload.
#[test]
fn source_ref_locators_resolve_into_payload() {
    let payload_bytes = fs::read(dir().join("artifacts/observations.json")).unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&payload_bytes).unwrap();
    let mut resolved = 0usize;
    for path in [
        "populated/export-page-01.json",
        "populated/export-page-02.json",
        "retry/delta-after-checkpoint.json",
    ] {
        let (_, envelope) = decode_doc(&fs::read(dir().join(path)).unwrap());
        let page: ExportPage = serde_json::from_value(envelope["result"].clone()).unwrap();
        for record in page.entities.iter().chain(&page.links) {
            let body: RecordBody = serde_json::from_str(&record.body_json).unwrap();
            for source_ref in body.source_refs {
                assert_eq!(source_ref.artifact_id, "observations");
                match source_ref.locator {
                    Locator::JsonPointer { pointer } => assert!(
                        payload.pointer(&pointer).is_some(),
                        "{pointer} does not resolve into the payload"
                    ),
                    Locator::ByteRange { start, end } => assert!(
                        start <= end && end as usize <= payload_bytes.len(),
                        "byte range {start}..{end} exceeds the payload"
                    ),
                }
                resolved += 1;
            }
        }
    }
    assert!(resolved > 0, "no source_refs were resolved");
}

/// The delta retry must resume from the populated export's checkpoint, not
/// from an unrelated token: its request `after` equals the final page's
/// checkpoint value.
#[test]
fn delta_retry_chains_to_populated_checkpoint() {
    let (_, checkpoint_doc) =
        decode_doc(&fs::read(dir().join("populated/export-page-02.json")).unwrap());
    let checkpoint = checkpoint_doc["result"]["checkpoint"].as_str().unwrap();
    let (request, _) =
        decode_doc(&fs::read(dir().join("retry/delta-after-checkpoint.json")).unwrap());
    assert_eq!(request["after"].as_str(), Some(checkpoint));
}

#[test]
fn manifest_declares_required_coverage() {
    let bytes = fs::read(dir().join("manifest.json")).unwrap();
    let manifest = load_manifest(&bytes).unwrap();
    let coverage: BTreeSet<&str> = manifest
        .cases
        .iter()
        .flat_map(|c| c.coverage.iter().map(String::as_str))
        .collect();
    for required in [
        "success",
        "failure",
        "unconverged",
        "unverified",
        "correction",
        "source_unavailable",
        "retention_gap",
    ] {
        assert!(coverage.contains(required), "no case covers {required}");
    }
}

#[test]
fn populated_export_stays_pinned_to_one_snapshot() {
    let bytes = fs::read(dir().join("manifest.json")).unwrap();
    let manifest = load_manifest(&bytes).unwrap();
    let case = manifest
        .cases
        .iter()
        .find(|c| c.id == "populated-export")
        .unwrap();
    let pages: Vec<ExportPage> = case
        .files
        .iter()
        .map(|entry| {
            let (request, envelope) = decode_doc(&fs::read(dir().join(&entry.path)).unwrap());
            let request: ExportRequest = serde_json::from_value(request).unwrap();
            let envelope = decode_and_validate_export(
                serde_json::to_string(&envelope).unwrap().as_bytes(),
                &request,
            )
            .unwrap();
            envelope.result.unwrap()
        })
        .collect();
    assert!(pages.len() >= 2);
    assert!(pages[0].next_cursor.is_some());
    assert!(pages.last().unwrap().checkpoint.is_some());
    assert!(pages.iter().all(|p| {
        p.snapshot_seq == pages[0].snapshot_seq
            && p.snapshot_id == pages[0].snapshot_id
            && p.installation_id == pages[0].installation_id
            && p.store_epoch == pages[0].store_epoch
    }));
}

/// The manifest's required coverage tags only prove a case *claims* the
/// scenario; this test decodes the populated export's record bodies and
/// asserts each declared scenario is actually present on the wire.
#[test]
fn populated_export_contains_declared_scenarios() {
    let mut bodies = Vec::new();
    let mut gaps = Vec::new();
    for path in [
        "populated/export-page-01.json",
        "populated/export-page-02.json",
    ] {
        let (_, envelope) = decode_doc(&fs::read(dir().join(path)).unwrap());
        let page: ExportPage = serde_json::from_value(envelope["result"].clone()).unwrap();
        for record in page.entities.iter().chain(&page.links) {
            bodies.push(serde_json::from_str::<RecordBody>(&record.body_json).unwrap());
        }
        gaps.extend(page.gaps);
    }

    let bodies_of = |pred: &dyn Fn(&RecordBody) -> bool| -> Vec<&RecordBody> {
        bodies.iter().filter(|b| pred(b)).collect()
    };
    // failure: a verification that failed
    assert!(bodies.iter().any(|b| matches!(
        &b.data,
        RecordData::Entity {
            entity: EntityPayload::Verification {
                state: State::Failed,
                ..
            }
        }
    )));

    // success: a passed repair targeted by a verification_tests_repair link
    // whose source verification itself passed and whose tested_head binds to
    // the repair's result_head — the project plan only permits the VALIDATES
    // edge when tested_head == resulting_head can be confirmed.
    let passing_verifications: BTreeMap<(String, String), Option<String>> = bodies
        .iter()
        .filter_map(|b| match &b.data {
            RecordData::Entity {
                entity:
                    EntityPayload::Verification {
                        state: State::Passed,
                        tested_head,
                        ..
                    },
            } => Some((
                (b.source_id.clone(), b.revision.clone()),
                tested_head.clone(),
            )),
            _ => None,
        })
        .collect();
    let repair_result_heads: BTreeMap<(String, String), Option<String>> = bodies
        .iter()
        .filter_map(|b| match &b.data {
            RecordData::Entity {
                entity: EntityPayload::RepairAttempt { result_head, .. },
            } => Some((
                (b.source_id.clone(), b.revision.clone()),
                result_head.clone(),
            )),
            _ => None,
        })
        .collect();
    let verified_repairs: BTreeSet<(String, String)> = bodies
        .iter()
        .filter_map(|b| match &b.data {
            RecordData::Link {
                relation: Relation::VerificationTestsRepair,
                from,
                to,
            } => {
                let from_key = (from.source_id.clone(), from.revision.clone());
                let to_key = (to.source_id.clone(), to.revision.clone());
                let tested = passing_verifications.get(&from_key);
                let result = repair_result_heads.get(&to_key);
                match (tested, result) {
                    (Some(Some(tested_head)), Some(Some(result_head)))
                        if tested_head == result_head =>
                    {
                        Some(to_key)
                    }
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    assert!(bodies.iter().any(|b| {
        matches!(
            &b.data,
            RecordData::Entity {
                entity: EntityPayload::RepairAttempt {
                    state: State::Passed,
                    ..
                }
            }
        ) && verified_repairs.contains(&(b.source_id.clone(), b.revision.clone()))
    }));

    // unconverged: a repair still running
    assert!(bodies.iter().any(|b| matches!(
        &b.data,
        RecordData::Entity {
            entity: EntityPayload::RepairAttempt {
                state: State::Running,
                ..
            }
        }
    )));

    // unverified: a passed repair no verification_tests_repair link points at
    assert!(bodies.iter().any(|b| match &b.data {
        RecordData::Entity {
            entity:
                EntityPayload::RepairAttempt {
                    state: State::Passed,
                    ..
                },
        } => !verified_repairs.contains(&(b.source_id.clone(), b.revision.clone())),
        _ => false,
    }));

    // correction: a finding occurrence revised to accepted in a later revision
    assert!(bodies.iter().any(|b| {
        b.revision == "r2"
            && matches!(
                &b.data,
                RecordData::Entity {
                    entity: EntityPayload::FindingOccurrence {
                        disposition: Disposition::Accepted,
                        ..
                    }
                }
            )
    }));

    // tombstones: one entity and one link tombstone, each a successor revision
    // of the record it retracts — a retraction supersedes by sharing the
    // retracted record's source_id at a higher revision_seq.
    let entity_tombstones = bodies_of(&|b| matches!(b.data, RecordData::EntityTombstone { .. }));
    assert_eq!(entity_tombstones.len(), 1);
    for tombstone in &entity_tombstones {
        assert!(
            bodies.iter().any(|b| {
                matches!(b.data, RecordData::Entity { .. })
                    && b.source_id == tombstone.source_id
                    && b.revision_seq < tombstone.revision_seq
            }),
            "entity tombstone {} does not supersede an emitted entity revision",
            tombstone.source_id
        );
    }
    let link_tombstones = bodies_of(&|b| matches!(b.data, RecordData::LinkTombstone { .. }));
    assert_eq!(link_tombstones.len(), 1);
    for tombstone in &link_tombstones {
        let RecordData::LinkTombstone {
            relation, from, to, ..
        } = &tombstone.data
        else {
            continue;
        };
        assert!(
            bodies.iter().any(|b| {
                matches!(&b.data,
                    RecordData::Link {
                        relation: r,
                        from: f,
                        to: t
                    } if r == relation && f == from && t == to
                ) && b.source_id == tombstone.source_id
                    && b.revision_seq < tombstone.revision_seq
            }),
            "link tombstone {} does not supersede the asserted link record",
            tombstone.source_id
        );
    }

    // declared-absent evidence: missing record, unavailable artifact, retention
    assert!(gaps.iter().any(|g| {
        g.code == GapCode::NotRecorded && matches!(g.scope, GapScope::Revision { .. })
    }));
    assert!(gaps.iter().any(|g| {
        g.code == GapCode::SourceUnavailable && matches!(g.scope, GapScope::Artifact { .. })
    }));
    assert!(gaps.iter().any(|g| {
        g.code == GapCode::RetentionExpired && matches!(g.scope, GapScope::History { .. })
    }));
}

/// Builds a minimal manifest plus files in a temp dir, then mutates it into
/// each failure mode `check_manifest` must reject.
#[test]
fn check_manifest_rejects_broken_layouts() {
    let case_files = |dir: &Path| {
        fs::write(dir.join("a.json"), b"{}").unwrap();
        sha256(b"{}")
    };
    let manifest_with = |files: serde_json::Value| -> serde_json::Value {
        serde_json::json!({
            "manifest_version": "rui-fixtures/1",
            "protocol_version": PROTOCOL,
            "generated_by": "cargo run --example gen_fixtures",
            "cases": [{
                "id": "c",
                "kind": "export",
                "shape": "envelope",
                "description": "d",
                "files": files,
                "expect": {"outcome": "error", "code": "usage"},
                "coverage": ["x"]
            }]
        })
    };

    // Missing file on disk.
    let dir = tempfile::tempdir().unwrap();
    let sha = case_files(dir.path());
    let m: Manifest = serde_json::from_value(manifest_with(serde_json::json!([
        {"path": "a.json", "sha256": sha},
        {"path": "gone.json", "sha256": sha}
    ])))
    .unwrap();
    assert!(check_manifest(&m, dir.path()).is_err());

    // Digest mismatch.
    let m: Manifest = serde_json::from_value(manifest_with(serde_json::json!([
        {"path": "a.json", "sha256": "0".repeat(64)}
    ])))
    .unwrap();
    assert!(check_manifest(&m, dir.path()).is_err());

    // File on disk not listed in the manifest.
    fs::write(dir.path().join("extra.json"), b"{}").unwrap();
    let m: Manifest = serde_json::from_value(manifest_with(serde_json::json!([
        {"path": "a.json", "sha256": sha}
    ])))
    .unwrap();
    assert!(check_manifest(&m, dir.path()).is_err());
    fs::remove_file(dir.path().join("extra.json")).unwrap();

    // Duplicate listing.
    let m: Manifest = serde_json::from_value(manifest_with(serde_json::json!([
        {"path": "a.json", "sha256": sha},
        {"path": "a.json", "sha256": sha}
    ])))
    .unwrap();
    assert!(check_manifest(&m, dir.path()).is_err());
}

#[test]
fn invalid_manifest_entries_fail() {
    for bad in [
        r#"{"manifest_version":"rui-fixtures/9","protocol_version":"rui-evidence/1","generated_by":"cargo run --example gen_fixtures","cases":[]}"#,
        r#"{"manifest_version":"rui-fixtures/1","protocol_version":"rui-evidence/1","generated_by":"cargo run --example gen_fixtures","cases":[{"id":"a","kind":"export","shape":"page","description":"d","files":[],"expect":{"outcome":"accept"},"coverage":["x"]}]}"#,
        r#"{"manifest_version":"rui-fixtures/1","protocol_version":"rui-evidence/1","generated_by":"cargo run --example gen_fixtures","cases":[{"id":"a","kind":"bogus","shape":"page","description":"d","files":[{"path":"f","sha256":"s"}],"expect":{"outcome":"accept"},"coverage":["x"]}]}"#,
        r#"{"manifest_version":"rui-fixtures/1","protocol_version":"rui-evidence/1","generated_by":"cargo run --example gen_fixtures","cases":[{"id":"a","kind":"export","shape":"page","description":"d","files":[{"path":"f","sha256":"s"}],"expect":{"outcome":"accept"},"coverage":["x"],"surprise":true}]}"#,
        r#"{"manifest_version":"rui-fixtures/1","protocol_version":"rui-evidence/1","cases":[]}"#,
    ] {
        assert!(load_manifest(bad.as_bytes()).is_err(), "{bad}");
    }
}

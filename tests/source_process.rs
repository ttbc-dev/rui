//! Process-adapter tests for `ProcessSource`: the fake taisan
//! executable is spawned via argv (never a shell) and each failure
//! mode maps to a distinct error class — invalid JSON, unknown inner
//! version, non-zero exits, timeouts, oversized output, structured
//! error envelopes, and artifact fetch paths.

use rui::protocol::{ArtifactRequest, ExportRequest, ProtocolVersion};
use rui::source::{EvidenceSource, ProcessSource, SourceError};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

fn fake_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake_taisan.py")
}

/// An executable shell wrapper that exports `envs` then execs the fake
/// — each test gets an isolated mode without touching process env.
fn wrapper(dir: &Path, name: &str, envs: &[(&str, String)]) -> PathBuf {
    let script = dir.join(name);
    let mut text = String::from("#!/bin/sh\n");
    for (key, value) in envs {
        text += &format!("export {key}='{}'\n", value.replace('\'', "'\\''"));
    }
    text += &format!("exec python3 '{}' \"$@\"\n", fake_script().display());
    fs::write(&script, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    script
}

/// A tape dir holding `files` (fixture-relative paths) under names the
/// fake globs (`export-*.json`, `artifact-<id>.{json,bin}`).
fn tape(dir: &Path, files: &[(&str, &str)]) -> PathBuf {
    let tape = dir.join("tape");
    fs::create_dir_all(&tape).unwrap();
    for (src, dst) in files {
        fs::copy(fixture_dir().join(src), tape.join(dst)).unwrap();
    }
    tape
}

fn process(bin: &Path, timeout: Duration, cap: u64) -> ProcessSource {
    ProcessSource::new(bin.as_os_str(), "source-config", timeout, cap)
}

fn export_req(after: Option<&str>, cursor: Option<&str>) -> ExportRequest {
    ExportRequest {
        protocol_version: ProtocolVersion::V1,
        after: after.map(str::to_string),
        cursor: cursor.map(str::to_string),
        limit: 100,
    }
}

fn artifact_req(sha256: &str) -> ArtifactRequest {
    ArtifactRequest {
        protocol_version: ProtocolVersion::V1,
        artifact_id: "observations".to_string(),
        sha256: sha256.to_string(),
    }
}

const OBS_SHA: &str = "9a2817bc9a40f532c1c640626717f6ac944e31ff622684885ff124f399f0adb2";

fn exit_code(e: &SourceError) -> u8 {
    e.to_rui_error().exit_code()
}

fn logged_argv(path: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn export_replays_tape_and_forwards_tokens_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let tape = tape(
        dir.path(),
        &[
            ("populated/export-page-01.json", "export-01.json"),
            ("populated/export-page-02.json", "export-02.json"),
        ],
    );
    let log = dir.path().join("argv.log");
    let bin = wrapper(
        dir.path(),
        "fake",
        &[
            ("RUI_FAKE_TAISAN_TAPE", tape.display().to_string()),
            ("RUI_FAKE_TAISAN_ARGV", log.display().to_string()),
        ],
    );
    let mut src = process(&bin, Duration::from_secs(10), 1 << 20);

    let page = src
        .export_page(&export_req(None, None))
        .expect("initial export");
    assert_eq!(page.page.installation_id, "install-fixture");
    let page = src
        .export_page(&export_req(None, Some("cursor-page-2")))
        .expect("cursor continuation");
    assert_eq!(
        page.page.checkpoint.as_deref(),
        Some("checkpoint-populated")
    );

    // A token the tape does not record still reaches the process
    // byte-verbatim — the failure is "no matching doc", not mangling.
    let weird = "ckp/weird+= %奇";
    assert!(src.export_page(&export_req(Some(weird), None)).is_err());

    let argv = logged_argv(&log);
    assert_eq!(argv.len(), 3);
    fn flag_value<'a>(call: &'a [String], flag: &str) -> Option<&'a str> {
        call.iter()
            .position(|a| a == flag)
            .map(|i| call[i + 1].as_str())
    }
    assert_eq!(flag_value(&argv[0], "--after"), None);
    assert_eq!(flag_value(&argv[1], "--cursor"), Some("cursor-page-2"));
    assert_eq!(flag_value(&argv[2], "--after"), Some(weird));
    assert_eq!(&argv[0][..2], &["--config", "source-config"]);
}

#[test]
fn undecodable_output_maps_by_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    for (mode, want) in [
        ("garbage", 2u8),
        ("garbage-nonzero", 3),
        ("nonzero-empty", 3),
    ] {
        let bin = wrapper(
            dir.path(),
            &format!("fake-{mode}"),
            &[("RUI_FAKE_TAISAN_MODE", mode.to_string())],
        );
        let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
        let err = src.export_page(&export_req(None, None)).unwrap_err();
        assert_eq!(exit_code(&err), want, "mode {mode}: {err:?}");
    }
}

#[test]
fn unknown_inner_version_is_a_schema_violation() {
    let dir = tempfile::tempdir().unwrap();
    let tape = tape(
        dir.path(),
        &[("populated/export-page-01.json", "export-01.json")],
    );
    let bin = wrapper(
        dir.path(),
        "fake",
        &[
            ("RUI_FAKE_TAISAN_TAPE", tape.display().to_string()),
            ("RUI_FAKE_TAISAN_VERSION", "rui-evidence/9".to_string()),
        ],
    );
    let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
    let err = src.export_page(&export_req(None, None)).unwrap_err();
    assert!(matches!(
        err,
        SourceError::Invalid(rui::protocol::ValidationError::UnsupportedProtocol)
    ));
    assert_eq!(exit_code(&err), 2);
}

#[test]
fn error_envelopes_map_to_reason_classes() {
    let dir = tempfile::tempdir().unwrap();
    for (doc, want) in [
        ("errors/checkpoint-expired.json", 5u8),
        ("errors/snapshot-expired.json", 3),
    ] {
        let bin = wrapper(
            dir.path(),
            &format!("fake-{want}"),
            &[
                ("RUI_FAKE_TAISAN_MODE", "error".to_string()),
                (
                    "RUI_FAKE_TAISAN_ERROR",
                    fixture_dir().join(doc).display().to_string(),
                ),
            ],
        );
        let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
        let err = src.export_page(&export_req(None, None)).unwrap_err();
        assert!(matches!(err, SourceError::Protocol(_)), "{doc}: {err:?}");
        assert_eq!(exit_code(&err), want, "{doc}: {err:?}");
    }
}

#[test]
fn a_hung_call_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let bin = wrapper(
        dir.path(),
        "fake",
        &[("RUI_FAKE_TAISAN_MODE", "hang".to_string())],
    );
    let mut src = process(&bin, Duration::from_millis(300), 1 << 20);
    let err = src.export_page(&export_req(None, None)).unwrap_err();
    assert!(matches!(err, SourceError::Timeout(_)), "{err:?}");
    assert_eq!(exit_code(&err), 3);
}

#[test]
fn oversized_output_is_a_bound_violation() {
    let dir = tempfile::tempdir().unwrap();
    let bin = wrapper(
        dir.path(),
        "fake",
        &[("RUI_FAKE_TAISAN_MODE", "huge".to_string())],
    );
    let mut src = process(&bin, Duration::from_secs(10), 4096);
    let err = src.export_page(&export_req(None, None)).unwrap_err();
    assert!(matches!(err, SourceError::Bound(_)), "{err:?}");
    assert_eq!(exit_code(&err), 2);
}

#[test]
fn artifact_fetch_verifies_descriptor_and_delivers_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let tape = tape(
        dir.path(),
        &[
            (
                "artifacts/fetch-observations.json",
                "artifact-observations.json",
            ),
            ("artifacts/observations.json", "artifact-observations.bin"),
        ],
    );
    let bin = wrapper(
        dir.path(),
        "fake",
        &[("RUI_FAKE_TAISAN_TAPE", tape.display().to_string())],
    );
    let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
    let bytes = src.fetch_artifact(&artifact_req(OBS_SHA)).unwrap();
    assert_eq!(
        bytes,
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap()
    );

    // A request whose declared sha differs from the descriptor's is
    // rejected as a digest failure (exit 5), not served anyway.
    let dir2 = tempfile::tempdir().unwrap();
    let doc: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir().join("artifacts/fetch-observations.json")).unwrap(),
    )
    .unwrap();
    let mut doc = doc;
    doc["request"]["sha256"] = Value::from("f".repeat(64));
    let tape2 = dir2.path().join("tape");
    fs::create_dir_all(&tape2).unwrap();
    fs::write(
        tape2.join("artifact-observations.json"),
        serde_json::to_vec(&doc).unwrap(),
    )
    .unwrap();
    fs::copy(
        fixture_dir().join("artifacts/observations.json"),
        tape2.join("artifact-observations.bin"),
    )
    .unwrap();
    let bin2 = wrapper(
        dir2.path(),
        "fake",
        &[("RUI_FAKE_TAISAN_TAPE", tape2.display().to_string())],
    );
    let mut src2 = process(&bin2, Duration::from_secs(10), 1 << 20);
    let err = src2
        .fetch_artifact(&artifact_req(&"f".repeat(64)))
        .unwrap_err();
    assert_eq!(exit_code(&err), 5, "{err:?}");
}

#[test]
fn absent_artifact_is_an_explicit_protocol_error() {
    let dir = tempfile::tempdir().unwrap();
    for (doc, want) in [
        ("errors/artifact-unavailable.json", 3u8),
        ("errors/digest-mismatch.json", 5),
        ("errors/artifact-too-large.json", 2),
    ] {
        let bin = wrapper(
            dir.path(),
            &format!("fake-{want}"),
            &[
                ("RUI_FAKE_TAISAN_MODE", "error".to_string()),
                (
                    "RUI_FAKE_TAISAN_ERROR",
                    fixture_dir().join(doc).display().to_string(),
                ),
            ],
        );
        let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
        let err = src.fetch_artifact(&artifact_req(OBS_SHA)).unwrap_err();
        assert!(matches!(err, SourceError::Protocol(_)), "{doc}: {err:?}");
        assert_eq!(exit_code(&err), want, "{doc}: {err:?}");
    }
}

#[test]
fn artifact_size_mismatch_taxonomy() {
    // Under-delivered bytes are a source fault (3); over-delivered are
    // a contract violation (2) — including at the 1-byte boundary.
    for (env, want) in [
        (("RUI_FAKE_TAISAN_TRUNC", "4103"), 3u8), // exactly one short
        (("RUI_FAKE_TAISAN_PAD", "1"), 2u8),      // exactly one over
        (("RUI_FAKE_TAISAN_PAD", "10"), 2u8),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let tape = tape(
            dir.path(),
            &[
                (
                    "artifacts/fetch-observations.json",
                    "artifact-observations.json",
                ),
                ("artifacts/observations.json", "artifact-observations.bin"),
            ],
        );
        let bin = wrapper(
            dir.path(),
            &format!("fake-{want}"),
            &[
                ("RUI_FAKE_TAISAN_TAPE", tape.display().to_string()),
                (env.0, env.1.to_string()),
            ],
        );
        let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
        let err = src.fetch_artifact(&artifact_req(OBS_SHA)).unwrap_err();
        assert_eq!(exit_code(&err), want, "{}: {err:?}", env.0);
    }
}

#[test]
fn stdout_bound_fires_exactly_at_cap_plus_one() {
    for (bytes, over) in [(4096usize, false), (4097, true)] {
        let dir = tempfile::tempdir().unwrap();
        let bin = wrapper(
            dir.path(),
            "fake",
            &[
                ("RUI_FAKE_TAISAN_MODE", "exact".to_string()),
                ("RUI_FAKE_TAISAN_BYTES", bytes.to_string()),
            ],
        );
        let mut src = process(&bin, Duration::from_secs(10), 4096);
        let err = src.export_page(&export_req(None, None)).unwrap_err();
        if over {
            assert!(matches!(err, SourceError::Bound(_)), "{bytes}: {err:?}");
        } else {
            // Exactly at the cap reaches decode — which then fails as
            // undecodable output, never a bound violation.
            assert!(matches!(err, SourceError::Invalid(_)), "{bytes}: {err:?}");
        }
    }
}

#[test]
fn error_envelope_with_nonzero_exit_stays_authoritative() {
    let dir = tempfile::tempdir().unwrap();
    let bin = wrapper(
        dir.path(),
        "fake",
        &[
            ("RUI_FAKE_TAISAN_MODE", "error".to_string()),
            (
                "RUI_FAKE_TAISAN_ERROR",
                fixture_dir()
                    .join("errors/checkpoint-expired.json")
                    .display()
                    .to_string(),
            ),
            ("RUI_FAKE_TAISAN_EXIT", "7".to_string()),
        ],
    );
    let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
    let err = src.export_page(&export_req(None, None)).unwrap_err();
    assert!(matches!(err, SourceError::Protocol(_)), "{err:?}");
    assert_eq!(exit_code(&err), 5);
}

#[test]
fn stderr_tail_survives_a_giant_dump() {
    let dir = tempfile::tempdir().unwrap();
    let bin = wrapper(
        dir.path(),
        "fake",
        &[
            ("RUI_FAKE_TAISAN_MODE", "giant-stderr".to_string()),
            ("RUI_FAKE_TAISAN_STDERR", "100000".to_string()),
        ],
    );
    let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
    let err = src.export_page(&export_req(None, None)).unwrap_err();
    let SourceError::Unavailable(msg) = err else {
        panic!("expected Unavailable, got {err:?}");
    };
    assert!(
        msg.contains("END-MARKER"),
        "diagnostic tail must keep the end of stderr: {msg}"
    );
}

#[test]
fn accepted_artifact_without_output_is_a_source_fault() {
    let dir = tempfile::tempdir().unwrap();
    let tape = tape(
        dir.path(),
        &[(
            "artifacts/fetch-observations.json",
            "artifact-observations.json",
        )],
    );
    let bin = wrapper(
        dir.path(),
        "fake",
        &[
            ("RUI_FAKE_TAISAN_TAPE", tape.display().to_string()),
            ("RUI_FAKE_TAISAN_NO_BIN", "1".to_string()),
        ],
    );
    let mut src = process(&bin, Duration::from_secs(10), 1 << 20);
    let err = src.fetch_artifact(&artifact_req(OBS_SHA)).unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
    assert_eq!(exit_code(&err), 3);
}

// ---- CLI-level: the stored checkpoint must reach the spawned
// process verbatim, and an identity change must be a conflict. ----

fn rui(args: &[&str], envs: &[(&str, String)]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rui"));
    cmd.args(args).env_clear();
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().expect("failed to run rui binary")
}

fn registered_home(dir: &tempfile::TempDir) -> (PathBuf, PathBuf) {
    let home = dir.path().join("rui-home");
    let fake = dir.path().join("fake_taisan.py");
    fs::copy(fake_script(), &fake).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let envs = vec![("PATH", std::env::var("PATH").unwrap_or_default())];
    let out = rui(&["--home", home.to_str().unwrap(), "init"], &envs);
    assert!(out.status.success(), "init: {out:?}");
    let source_cfg = dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            fake.to_str().unwrap(),
            "--config",
            source_cfg.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(out.status.success(), "source add: {out:?}");
    (home, source_cfg)
}

fn sync_envs(tape: &Path, argv_log: Option<&Path>) -> Vec<(&'static str, String)> {
    let mut envs = vec![
        ("PATH", std::env::var("PATH").unwrap_or_default()),
        ("RUI_FAKE_TAISAN_TAPE", tape.display().to_string()),
    ];
    if let Some(log) = argv_log {
        envs.push(("RUI_FAKE_TAISAN_ARGV", log.display().to_string()));
    }
    envs
}

fn populated_tape(dir: &Path) -> PathBuf {
    tape(
        dir,
        &[
            ("populated/export-page-01.json", "export-01.json"),
            ("populated/export-page-02.json", "export-02.json"),
            (
                "artifacts/fetch-observations.json",
                "artifact-observations.json",
            ),
            ("artifacts/observations.json", "artifact-observations.bin"),
        ],
    )
}

#[test]
fn cli_resume_forwards_stored_checkpoint_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let (home, _cfg) = registered_home(&dir);
    let tape1 = populated_tape(&dir.path().join("t1"));
    let log = dir.path().join("argv.log");
    let envs1 = sync_envs(&tape1, Some(&log));
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &envs1,
    );
    assert!(out.status.success(), "initial sync: {out:?}");

    // The retry doc only answers argv carrying
    // `--after checkpoint-populated` — the stored checkpoint itself.
    let tape2 = tape(
        &dir.path().join("t2"),
        &[("retry/delta-after-checkpoint.json", "export-01.json")],
    );
    let envs2 = sync_envs(&tape2, Some(&log));
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &envs2,
    );
    assert!(out.status.success(), "resume sync: {out:?}");

    let argv = logged_argv(&log);
    let resume_call = argv.last().unwrap();
    let after_at = resume_call
        .iter()
        .position(|a| a == "--after")
        .expect("resume call carries --after");
    assert_eq!(resume_call[after_at + 1], "checkpoint-populated");
}

#[test]
fn cli_installation_change_is_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let (home, _cfg) = registered_home(&dir);
    let tape1 = populated_tape(&dir.path().join("t1"));
    let envs1 = sync_envs(&tape1, None);
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &envs1,
    );
    assert!(out.status.success(), "initial sync: {out:?}");

    // A resumed export from a different installation is a new history
    // generation — conflict, never silent adoption.
    let mut doc: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir().join("retry/delta-after-checkpoint.json")).unwrap(),
    )
    .unwrap();
    doc["envelope"]["result"]["installation_id"] = Value::from("install-other");
    let tape2 = dir.path().join("t2/tape");
    fs::create_dir_all(&tape2).unwrap();
    fs::write(
        tape2.join("export-01.json"),
        serde_json::to_vec(&doc).unwrap(),
    )
    .unwrap();
    let envs2 = sync_envs(&tape2, None);
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &envs2,
    );
    assert_eq!(out.status.code(), Some(5), "{out:?}");
}

#[test]
fn every_reason_code_has_a_failing_fake_case() {
    // AC: every reason code the proposal names has a failing
    // fake-executable case asserting its mapped error and exit class
    // (docs/source-contract.md's class-A table).
    for (code, want) in [
        ("unsupported_protocol", 2u8),
        ("invalid_request", 2),
        ("invalid_cursor", 3),
        ("snapshot_expired", 3),
        ("checkpoint_expired", 5),
        ("installation_mismatch", 5),
        ("epoch_mismatch", 5),
        ("record_too_large", 2),
        ("artifact_unavailable", 3),
        ("artifact_too_large", 2),
        ("digest_mismatch", 5),
        ("usage", 2),
        ("config", 4),
        ("store", 4),
        ("forbidden", 2),
        ("store_unavailable", 3),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let errdoc = dir.path().join("err.json");
        fs::write(
            &errdoc,
            serde_json::json!({
                "schema_version": "1",
                "status": "error",
                "result": null,
                "reason": {"code": code, "message": format!("{code} case")},
                "evidence_refs": [],
            })
            .to_string(),
        )
        .unwrap();
        let bin = wrapper(
            dir.path(),
            "err",
            &[
                ("RUI_FAKE_TAISAN_MODE", "error".to_string()),
                ("RUI_FAKE_TAISAN_ERROR", errdoc.display().to_string()),
            ],
        );
        let mut src = process(&bin, Duration::from_secs(5), 1 << 20);
        let err = src.export_page(&export_req(None, None)).unwrap_err();
        let SourceError::Protocol(reason) = err else {
            panic!("{code}: expected a protocol error, got {err:?}");
        };
        // The wire code round-trips — a typoed name fails deserialize.
        let named = serde_json::to_value(reason.code).unwrap();
        assert_eq!(named.as_str().unwrap(), code, "{code}");
        assert_eq!(exit_code(&SourceError::Protocol(reason)), want, "{code}");
    }
}

#[test]
fn epoch_change_mid_sequence_is_a_conflict() {
    // Mirror of cli_installation_change_is_a_conflict for store_epoch:
    // a resumed export under a different epoch is a new generation —
    // conflict, never silent adoption.
    let dir = tempfile::tempdir().unwrap();
    let (home, _cfg) = registered_home(&dir);
    let tape1 = populated_tape(&dir.path().join("t1"));
    let envs1 = sync_envs(&tape1, None);
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &envs1,
    );
    assert!(out.status.success(), "initial sync: {out:?}");

    let mut doc: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir().join("retry/delta-after-checkpoint.json")).unwrap(),
    )
    .unwrap();
    doc["envelope"]["result"]["store_epoch"] = Value::from("epoch-other");
    let tape2 = dir.path().join("t2/tape");
    fs::create_dir_all(&tape2).unwrap();
    fs::write(
        tape2.join("export-01.json"),
        serde_json::to_vec(&doc).unwrap(),
    )
    .unwrap();
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &sync_envs(&tape2, None),
    );
    assert_eq!(out.status.code(), Some(5), "{out:?}");
}

#[test]
fn failed_sync_commits_nothing() {
    // AC: a fake run that dies mid-sync leaves no staged state committed
    // — the checkpoint does not advance and the page-1 records are not
    // visible to read paths.
    let dir = tempfile::tempdir().unwrap();
    let (home, _cfg) = registered_home(&dir);
    let tape1 = populated_tape(&dir.path().join("t1"));
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &sync_envs(&tape1, None),
    );
    assert!(out.status.success(), "initial sync: {out:?}");

    // Page 1 of the resume is a valid non-terminal delta that would
    // commit `delta-addresses`; page 2 dies on checkpoint_expired.
    let mut delta: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir().join("retry/delta-after-checkpoint.json")).unwrap(),
    )
    .unwrap();
    delta["envelope"]["result"]["checkpoint"] = Value::Null;
    delta["envelope"]["result"]["next_cursor"] = Value::from("cursor-more");
    let errdoc: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir().join("errors/checkpoint-expired.json")).unwrap(),
    )
    .unwrap();
    let tape2 = dir.path().join("t2/tape");
    fs::create_dir_all(&tape2).unwrap();
    fs::write(
        tape2.join("export-01.json"),
        serde_json::to_vec(&delta).unwrap(),
    )
    .unwrap();
    fs::write(
        tape2.join("export-02.json"),
        serde_json::to_vec(&serde_json::json!({
            "request": {
                "after": null,
                "cursor": "cursor-more",
                "limit": 100,
                "protocol_version": "rui-evidence/1"
            },
            "envelope": errdoc,
        }))
        .unwrap(),
    )
    .unwrap();
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &sync_envs(&tape2, None),
    );
    assert_eq!(out.status.code(), Some(5), "{out:?}");

    // The committed checkpoint did not advance.
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "status",
            "--source",
            "taisan-fixture",
        ],
        &[],
    );
    assert!(out.status.success(), "status: {out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        v["bundles"][0]["checkpoint"].as_str().unwrap(),
        "checkpoint-populated"
    );

    // The staged page never committed — `delta-addresses` is absent.
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "explain",
            "--source",
            "taisan-fixture",
            "--record",
            "delta-addresses",
        ],
        &[],
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["bundles"].as_array().unwrap().is_empty(),
        "staged record leaked into committed state: {v}"
    );
}

#[test]
fn valid_outer_with_invalid_inner_is_a_schema_violation() {
    // AC: a well-formed outer envelope whose inner `rui-evidence/1`
    // payload fails validation is a schema violation (2) — distinct
    // from malformed outer JSON and from unknown protocol versions.
    let dir = tempfile::tempdir().unwrap();
    let mut doc: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir().join("populated/export-page-01.json")).unwrap(),
    )
    .unwrap();
    // snapshot_seq must equal the outer as_of; break the tie.
    doc["envelope"]["result"]["snapshot_seq"] = Value::from(999);
    let tape = tape(
        &dir.path().join("t"),
        &[("populated/export-page-01.json", "export-01.json")],
    );
    fs::write(
        tape.join("export-01.json"),
        serde_json::to_vec(&doc).unwrap(),
    )
    .unwrap();
    let bin = wrapper(
        dir.path(),
        "inner",
        &[("RUI_FAKE_TAISAN_TAPE", tape.display().to_string())],
    );
    let mut src = process(&bin, Duration::from_secs(5), 1 << 20);
    let err = src.export_page(&export_req(None, None)).unwrap_err();
    assert!(matches!(err, SourceError::Invalid(_)), "{err:?}");
    assert_eq!(exit_code(&err), 2);
}

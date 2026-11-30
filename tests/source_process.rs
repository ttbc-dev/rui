//! Process-adapter tests for `ProcessSource`: the fake taisan
//! executable is spawned via argv (never a shell) and each failure
//! mode maps to a distinct error class — invalid JSON, unknown inner
//! version, non-zero exits, timeouts, oversized output, structured
//! error envelopes, and artifact fetch paths.

use rui::protocol::{ArtifactRequest, ErrorCode, ExportRequest, ProtocolVersion, ValidationError};
use rui::source::{EvidenceSource, ProcessSource, SourceError};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Per-call deadline for the process-source tests.
const TEST_TIMEOUT: Duration = Duration::from_secs(10);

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

/// A guaranteed-existing regular file standing in for the declared
/// producer store — the fake never reads it, but `ProcessSource`
/// requires it to exist before spawning.
fn store_db() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")
}

fn process(bin: &Path, cap: u64) -> ProcessSource {
    ProcessSource::new(
        bin.as_os_str(),
        "source-config",
        store_db().as_os_str(),
        cap,
    )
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

const OBS_SHA: &str = "f9f5d4445ca6451eee0a0d1e684bcc4859811bac4668e7a04c596434c7d331f4";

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
    let mut src = process(&bin, 1 << 20);

    let page = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .expect("initial export");
    assert_eq!(page.page.installation_id, "install-fixture");
    let page = src
        .export_page(&export_req(None, Some("cursor-page-2")), TEST_TIMEOUT)
        .expect("cursor continuation");
    assert_eq!(
        page.page.checkpoint.as_deref(),
        Some("checkpoint-populated")
    );

    // A token the tape does not record still reaches the process
    // byte-verbatim — the failure is "no matching doc", not mangling.
    let weird = "ckp/weird+= %奇";
    assert!(
        src.export_page(&export_req(Some(weird), None), TEST_TIMEOUT)
            .is_err()
    );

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
    // The declared store path reaches the producer as `--db` on every
    // call, so resolution never depends on the child's cwd.
    assert_eq!(
        flag_value(&argv[0], "--db"),
        Some(store_db().to_str().unwrap())
    );
}

#[test]
fn a_missing_declared_store_fails_before_spawn() {
    // INV-004: the producer auto-creates an empty store at a missing
    // --db path; rui refuses instead — a local fault (4), and the
    // child is never spawned.
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("workloop.db"); // never created
    let bin = wrapper(
        dir.path(),
        "fake",
        &[("RUI_FAKE_TAISAN_MODE", "garbage".to_string())],
    );
    let mut src = ProcessSource::new(bin.as_os_str(), "source-config", gone.as_os_str(), 1 << 20);
    let err = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .unwrap_err();
    assert!(matches!(err, SourceError::Local(_)), "{err:?}");
    assert_eq!(exit_code(&err), 4);

    // A directory at the declared path fails the same way — not a
    // regular file is never a store.
    let mut src = ProcessSource::new(
        bin.as_os_str(),
        "source-config",
        dir.path().as_os_str(),
        1 << 20,
    );
    let err = src
        .fetch_artifact(&artifact_req(OBS_SHA), TEST_TIMEOUT)
        .unwrap_err();
    assert!(matches!(err, SourceError::Local(_)), "{err:?}");
    assert_eq!(exit_code(&err), 4);
}

#[test]
fn export_preserves_unrelated_optional_fields_in_raw_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let tape = tape(
        dir.path(),
        &[("populated/export-page-01.json", "export-01.json")],
    );
    let doc_path = tape.join("export-01.json");
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&doc_path).unwrap()).unwrap();
    doc["envelope"]["future_extension"] = serde_json::json!({"note": "retained extension"});
    doc["envelope"]["result"]["future_optional"] = Value::from(true);
    fs::write(&doc_path, serde_json::to_vec(&doc).unwrap()).unwrap();
    let bin = wrapper(
        dir.path(),
        "fake",
        &[("RUI_FAKE_TAISAN_TAPE", tape.display().to_string())],
    );
    let mut src = process(&bin, 1 << 20);
    let page = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .expect("extension fields must not sink a valid answer");
    assert_eq!(page.page.installation_id, "install-fixture");
    assert_eq!(page.as_of, Some(40));
    let raw: Value = serde_json::from_slice(&page.raw).unwrap();
    assert_eq!(raw["future_extension"]["note"], "retained extension");
    assert_eq!(raw["result"]["future_optional"], true);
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
        let mut src = process(&bin, 1 << 20);
        let err = src
            .export_page(&export_req(None, None), TEST_TIMEOUT)
            .unwrap_err();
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
    let mut src = process(&bin, 1 << 20);
    let err = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .unwrap_err();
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
        let mut src = process(&bin, 1 << 20);
        let err = src
            .export_page(&export_req(None, None), TEST_TIMEOUT)
            .unwrap_err();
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
    let mut src = process(&bin, 1 << 20);
    let err = src
        .export_page(&export_req(None, None), Duration::from_millis(300))
        .unwrap_err();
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
    let mut src = process(&bin, 4096);
    let err = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .unwrap_err();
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
    let mut src = process(&bin, 1 << 20);
    let bytes = src
        .fetch_artifact(&artifact_req(OBS_SHA), TEST_TIMEOUT)
        .unwrap();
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
    let mut src2 = process(&bin2, 1 << 20);
    let err = src2
        .fetch_artifact(&artifact_req(&"f".repeat(64)), TEST_TIMEOUT)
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
        let mut src = process(&bin, 1 << 20);
        let err = src
            .fetch_artifact(&artifact_req(OBS_SHA), TEST_TIMEOUT)
            .unwrap_err();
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
        let mut src = process(&bin, 1 << 20);
        let err = src
            .fetch_artifact(&artifact_req(OBS_SHA), TEST_TIMEOUT)
            .unwrap_err();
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
        let mut src = process(&bin, 4096);
        let err = src
            .export_page(&export_req(None, None), TEST_TIMEOUT)
            .unwrap_err();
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
    let mut src = process(&bin, 1 << 20);
    let err = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .unwrap_err();
    assert!(matches!(err, SourceError::Protocol(_)), "{err:?}");
    assert_eq!(exit_code(&err), 5);
}

#[test]
fn over_bound_stdout_with_a_crash_is_a_source_fault() {
    // Over-bound output from a producer that also exits non-zero is
    // the source fault (3) — deterministically, never the bound (2):
    // stdout volume no longer kills the child mid-answer, so the exit
    // status is always the producer's own.
    let dir = tempfile::tempdir().unwrap();
    let bin = wrapper(
        dir.path(),
        "fake",
        &[
            ("RUI_FAKE_TAISAN_MODE", "huge".to_string()),
            ("RUI_FAKE_TAISAN_EXIT", "7".to_string()),
        ],
    );
    let mut src = process(&bin, 1024);
    let err = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
    assert_eq!(exit_code(&err), 3);
}

#[test]
fn giant_stderr_never_reaches_diagnostics() {
    // stderr is producer-controlled text: the drain keeps the pipe
    // moving, but the bytes are discarded — diagnostics carry codes
    // and safe identifiers only, never producer output.
    let dir = tempfile::tempdir().unwrap();
    let bin = wrapper(
        dir.path(),
        "fake",
        &[
            ("RUI_FAKE_TAISAN_MODE", "giant-stderr".to_string()),
            ("RUI_FAKE_TAISAN_STDERR", "100000".to_string()),
        ],
    );
    let mut src = process(&bin, 1 << 20);
    let err = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .unwrap_err();
    let SourceError::Unavailable(msg) = err else {
        panic!("expected Unavailable, got {err:?}");
    };
    assert!(
        !msg.contains("END-MARKER"),
        "producer stderr must not leak into diagnostics: {msg}"
    );
}

#[test]
fn giant_stderr_never_changes_a_valid_answer() {
    // stderr is diagnostic-only: a producer that floods it past any
    // bound must still get its valid envelope answered — the drain
    // bounds memory, it never kills the child.
    let dir = tempfile::tempdir().unwrap();
    let tape = tape(
        dir.path(),
        &[("populated/export-page-01.json", "export-01.json")],
    );
    // A wrapper that floods stderr before exec'ing the replay fake.
    let script = dir.path().join("fake");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\npython3 -c 'import sys; sys.stderr.write(\"y\" * 200000)'\nexport RUI_FAKE_TAISAN_TAPE='{}'\nexec python3 '{}' \"$@\"\n",
            tape.display(),
            fake_script().display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut src = process(&script, 1 << 20);
    let page = src
        .export_page(&export_req(None, None), TEST_TIMEOUT)
        .expect("flooded stderr must not sink a valid answer");
    assert_eq!(page.page.installation_id, "install-fixture");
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
    let mut src = process(&bin, 1 << 20);
    let err = src
        .fetch_artifact(&artifact_req(OBS_SHA), TEST_TIMEOUT)
        .unwrap_err();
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
    let store = dir.path().join("workloop.db");
    fs::write(&store, "store bytes\n").unwrap();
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
            "--db",
            store.to_str().unwrap(),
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
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("install-other"), "{stderr}");
}

/// Expected (wire name, exit class) per reason code — the class-A
/// table in docs/source-contract.md. Exhaustive on purpose: adding an
/// `ErrorCode` variant fails the build until this oracle is updated.
fn expected(code: ErrorCode) -> (&'static str, u8) {
    match code {
        ErrorCode::UnsupportedProtocol => ("unsupported_protocol", 2),
        ErrorCode::InvalidRequest => ("invalid_request", 2),
        ErrorCode::InvalidCursor => ("invalid_cursor", 3),
        ErrorCode::SnapshotExpired => ("snapshot_expired", 3),
        ErrorCode::CheckpointExpired => ("checkpoint_expired", 5),
        ErrorCode::InstallationMismatch => ("installation_mismatch", 5),
        ErrorCode::EpochMismatch => ("epoch_mismatch", 5),
        ErrorCode::RecordTooLarge => ("record_too_large", 2),
        ErrorCode::ArtifactUnavailable => ("artifact_unavailable", 3),
        ErrorCode::ArtifactTooLarge => ("artifact_too_large", 2),
        ErrorCode::DigestMismatch => ("digest_mismatch", 5),
        ErrorCode::Usage => ("usage", 2),
        ErrorCode::Config => ("config", 4),
        ErrorCode::Store => ("store", 4),
        ErrorCode::Forbidden => ("forbidden", 2),
        ErrorCode::StoreUnavailable => ("store_unavailable", 3),
    }
}

#[test]
fn every_reason_code_has_a_failing_fake_case() {
    // AC: every reason code the proposal names has a failing
    // fake-executable case asserting its mapped error and exit class
    // (docs/source-contract.md's class-A table). Iterating
    // `ErrorCode::ALL` keeps the sweep bound to the enum — any variant
    // added to the enum is exercised even if this list is not updated.
    // The error envelope reuses
    // the fixture shape as its single source of truth; only the
    // code/message differ per case.
    let template: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir().join("errors/checkpoint-expired.json")).unwrap(),
    )
    .unwrap();
    for code in ErrorCode::ALL {
        let code = *code;
        let (want_name, want) = expected(code);
        // The serde wire name is checked against the doc-derived
        // literal — a wrong `rename` would silently self-agree.
        let serialized = serde_json::to_value(code).unwrap();
        assert_eq!(serialized.as_str().unwrap(), want_name, "{code:?}");
        let dir = tempfile::tempdir().unwrap();
        let mut doc = template.clone();
        doc["reason"]["code"] = Value::from(want_name);
        doc["reason"]["message"] = Value::from(format!("{want_name} case"));
        // Artifact-scoped codes travel the artifact path — its
        // envelope validation requires the artifact command kind; the
        // rest are export answers. The sweep pins the reason→class
        // mapping, not each subcommand's plumbing.
        let artifact_scoped = matches!(
            code,
            ErrorCode::ArtifactUnavailable
                | ErrorCode::ArtifactTooLarge
                | ErrorCode::DigestMismatch
        );
        if artifact_scoped {
            doc["command"]["kind"] = Value::from("evidence_artifact");
        }
        let errdoc = dir.path().join("err.json");
        fs::write(&errdoc, serde_json::to_vec(&doc).unwrap()).unwrap();
        let bin = wrapper(
            dir.path(),
            "err",
            &[
                ("RUI_FAKE_TAISAN_MODE", "error".to_string()),
                ("RUI_FAKE_TAISAN_ERROR", errdoc.display().to_string()),
            ],
        );
        let mut src = process(&bin, 1 << 20);
        let err = if artifact_scoped {
            src.fetch_artifact(&artifact_req(OBS_SHA), Duration::from_secs(10))
                .unwrap_err()
        } else {
            src.export_page(&export_req(None, None), Duration::from_secs(10))
                .unwrap_err()
        };
        let SourceError::Protocol(reason) = err else {
            panic!("{want_name}: expected a protocol error, got {err:?}");
        };
        assert_eq!(reason.code, code, "{want_name}");
        assert_eq!(
            exit_code(&SourceError::Protocol(reason)),
            want,
            "{want_name}"
        );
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
    // Exit 5 alone would not name the cause — the identity-conflict
    // message must cite the epoch that actually changed.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("epoch-other"), "{stderr}");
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
    // Page 2 is requested by cursor only (after=null) — the fake
    // matches taped docs on the full {after, cursor, limit} triple, so
    // this stubbed request is exactly what the engine sends for a
    // non-terminal continuation.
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
    let bundles = v["bundles"].as_array().unwrap();
    assert_eq!(bundles.len(), 1, "{v}");
    assert_eq!(
        bundles[0]["checkpoint"].as_str().unwrap(),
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
    assert!(out.status.success(), "explain: {out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["bundles"].as_array().unwrap().is_empty(),
        "staged record leaked into committed state: {v}"
    );

    // Positive control: the same page-1 doc commits `delta-addresses`
    // when page 2 does not fail — otherwise the absence above proves
    // nothing.
    let tape3 = tape(
        &dir.path().join("t3"),
        &[("retry/delta-after-checkpoint.json", "export-01.json")],
    );
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &sync_envs(&tape3, None),
    );
    assert!(out.status.success(), "control sync: {out:?}");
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
    assert!(out.status.success(), "control explain: {out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        !v["bundles"].as_array().unwrap().is_empty(),
        "delta-addresses missing after a successful resume: {v}"
    );
}

#[test]
fn cli_missing_declared_store_fails_sync() {
    // INV-004: the declared store vanished between registration and
    // sync — the sync fails explicitly (4), the producer is never
    // spawned, and no empty index is committed.
    let dir = tempfile::tempdir().unwrap();
    let (home, _cfg) = registered_home(&dir);
    fs::remove_file(dir.path().join("workloop.db")).unwrap();
    let tape = populated_tape(&dir.path().join("t1"));
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &sync_envs(&tape, None),
    );
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("workloop.db"), "{stderr}");
    assert!(out.stdout.is_empty(), "no partial document on failure");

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
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["bundles"][0]["synced"], false, "nothing committed: {v}");
}

#[test]
fn cli_legacy_source_without_db_fails_sync() {
    // INV-005: a source registered before `--db` existed has no store
    // path — sync refuses explicitly rather than falling back to a
    // cwd-resolved default store. The refusal must advise a recovery
    // that actually works: `source add` refuses a second registration,
    // so the advice can only be "remove [source], then re-register".
    // This test runs that documented recovery to a successful sync.
    let dir = tempfile::tempdir().unwrap();
    let (home, source_cfg) = registered_home(&dir);
    let config_path = home.join("config.toml");
    let text = fs::read_to_string(&config_path).unwrap();
    let stripped: String = text
        .lines()
        .filter(|l| !l.starts_with("db = "))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&config_path, stripped).unwrap();

    let tape = populated_tape(&dir.path().join("t1"));
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &sync_envs(&tape, None),
    );
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no store path"), "{stderr}");
    // The recovery advice must be executable: `source add` refuses a
    // second registration, so the message directs the operator at the
    // [source] table in this home's config.toml first.
    assert!(stderr.contains("[source]"), "{stderr}");
    assert!(stderr.contains("config.toml"), "{stderr}");
    assert!(out.stdout.is_empty(), "no partial document on failure");

    // Execute the recovery the message describes: remove the [source]
    // table (it is the last table rui writes) and re-register with the
    // original arguments plus --db.
    let text = fs::read_to_string(&config_path).unwrap();
    let unregistered: String = text
        .lines()
        .take_while(|l| l.trim() != "[source]")
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&config_path, unregistered).unwrap();
    let envs = vec![("PATH", std::env::var("PATH").unwrap_or_default())];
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
            dir.path().join("fake_taisan.py").to_str().unwrap(),
            "--config",
            source_cfg.to_str().unwrap(),
            "--db",
            dir.path().join("workloop.db").to_str().unwrap(),
        ],
        &envs,
    );
    assert!(out.status.success(), "re-register with --db: {out:?}");

    // The recovered registration syncs normally.
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &sync_envs(&tape, None),
    );
    assert!(out.status.success(), "sync after recovery: {out:?}");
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
    let mut src = process(&bin, 1 << 20);
    let err = src
        .export_page(&export_req(None, None), Duration::from_secs(10))
        .unwrap_err();
    // Name the exact variant: malformed JSON lands on InvalidJson and
    // an unknown inner version on UnsupportedProtocol — a plain
    // `Invalid(_)` match could not tell the three cases apart.
    assert!(
        matches!(err, SourceError::Invalid(ValidationError::InvalidField)),
        "{err:?}"
    );
    assert_eq!(exit_code(&err), 2);
}

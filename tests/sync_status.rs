//! End-to-end CLI tests for `rui sync` and `rui status`: the real
//! process adapter drives `tests/fake_taisan.py`, a replay of the
//! populated fixture tape, through the committed index.

use rui::lock::{HomeLock, LockMode};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn rui(args: &[&str], envs: &[(&str, String)]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rui"));
    cmd.args(args).env_clear();
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().expect("failed to run rui binary")
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

/// A home with the fake taisan registered, plus the tape dir the fake
/// replays (kept alive by the returned TempDir).
fn registered_home() -> (tempfile::TempDir, PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("rui-home");
    let tape = tempfile::tempdir().unwrap();

    // Replay the populated fixture through the fake CLI.
    for page in ["export-page-01.json", "export-page-02.json"] {
        fs::copy(
            fixture_dir().join("populated").join(page),
            tape.path().join(page),
        )
        .unwrap();
    }
    fs::copy(
        fixture_dir().join("artifacts/fetch-observations.json"),
        tape.path().join("artifact-observations.json"),
    )
    .unwrap();
    fs::copy(
        fixture_dir().join("artifacts/observations.json"),
        tape.path().join("artifact-observations.bin"),
    )
    .unwrap();

    // An executable copy of the fake — tape fixtures stay read-only.
    let fake = dir.path().join("fake_taisan.py");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake_taisan.py"),
        &fake,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let source_cfg = dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let store = dir.path().join("workloop.db");
    fs::write(&store, "store\n").unwrap();

    let envs = vec![
        ("PATH", std::env::var("PATH").unwrap_or_default()),
        ("RUI_FAKE_TAISAN_TAPE", tape.path().display().to_string()),
    ];
    let out = rui(&["--home", home.to_str().unwrap(), "init"], &envs);
    assert!(out.status.success(), "init: {out:?}");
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
    (dir, home, tape)
}

fn envs_for(tape: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("PATH", std::env::var("PATH").unwrap_or_default()),
        ("RUI_FAKE_TAISAN_TAPE", tape.display().to_string()),
    ]
}

fn envelope(out: &std::process::Output) -> Value {
    serde_json::from_slice(&out.stdout).expect("stdout is one JSON document")
}

#[test]
fn cli_sync_then_status_end_to_end() {
    let (_dir, home, tape) = registered_home();
    let envs = envs_for(tape.path());

    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &envs,
    );
    assert!(
        out.status.success(),
        "sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env = envelope(&out);
    assert_eq!(env["schema_version"], "rui-output/1");
    assert_eq!(env["query"]["command"], "sync");
    assert_eq!(env["answer"]["status"], "answered");
    let report = &env["bundles"][0];
    assert_eq!(report["pages"], 2);
    assert_eq!(report["artifacts"], 1);
    assert!(report["records"].as_u64().unwrap() > 0);
    assert_eq!(env["last_sync"], report["checkpoint"]);
    // Exactly one document on stdout, nothing on stderr.
    assert!(out.stderr.is_empty());

    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "status",
            "--source",
            "taisan-fixture",
        ],
        &envs,
    );
    assert!(out.status.success());
    let env = envelope(&out);
    assert_eq!(env["query"]["command"], "status");
    let status = &env["bundles"][0];
    assert_eq!(status["synced"], true);
    assert_eq!(status["installation_id"], "install-fixture");
    assert_eq!(status["store_epoch"], "epoch-fixture");
    assert_eq!(status["checkpoint"], report["checkpoint"]);
    assert_eq!(env["last_sync"], report["checkpoint"]);
    assert!(
        !env["coverage"]["rows"].as_array().unwrap().is_empty(),
        "populated gaps surface in status coverage: {}",
        env["coverage"]
    );
}

#[test]
fn cli_status_never_synced_answers_empty() {
    let (_dir, home, tape) = registered_home();
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "status",
            "--source",
            "taisan-fixture",
        ],
        &envs_for(tape.path()),
    );
    assert!(out.status.success());
    let env = envelope(&out);
    assert_eq!(env["answer"]["status"], "answered");
    let status = &env["bundles"][0];
    assert_eq!(status["synced"], false);
    assert_eq!(status["checkpoint"], Value::Null);
    assert_eq!(env["last_sync"], Value::Null);
    assert!(env["coverage"]["rows"].as_array().unwrap().is_empty());
}

#[test]
fn cli_status_exposes_declared_db() {
    // INV-002: the status bundle surfaces the store path declared at
    // registration — the canonicalized `--db` value, verbatim.
    let (dir, home, tape) = registered_home();
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "status",
            "--source",
            "taisan-fixture",
        ],
        &envs_for(tape.path()),
    );
    assert!(out.status.success());
    let env = envelope(&out);
    let declared = dir.path().join("workloop.db").canonicalize().unwrap();
    assert_eq!(
        env["bundles"][0]["source"]["db"],
        serde_json::Value::from(declared.to_str().unwrap()),
    );
}

#[test]
fn cli_status_reports_null_db_for_legacy_registration() {
    // INV-005: a source registered before `--db` existed reports
    // `source.db` as null rather than omitting the field.
    let (_dir, home, tape) = registered_home();
    let config_path = home.join("config.toml");
    let text = fs::read_to_string(&config_path).unwrap();
    let stripped: String = text
        .lines()
        .filter(|l| !l.starts_with("db = "))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&config_path, stripped).unwrap();

    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "status",
            "--source",
            "taisan-fixture",
        ],
        &envs_for(tape.path()),
    );
    assert!(out.status.success());
    let env = envelope(&out);
    assert_eq!(env["bundles"][0]["source"]["db"], Value::Null);
}

#[test]
fn cli_status_warns_on_stateless_non_empty_store() {
    let (_dir, home, tape) = registered_home();
    // Initialize the graph store without any sync: non-empty, opens
    // fine, but carries no committed source state.
    rui::graph::GraphStore::open(&home.join("graph")).unwrap();
    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "status",
            "--source",
            "taisan-fixture",
        ],
        &envs_for(tape.path()),
    );
    assert!(out.status.success());
    let env = envelope(&out);
    assert_eq!(env["answer"]["status"], "answered");
    let status = &env["bundles"][0];
    assert_eq!(status["synced"], false);
    assert_eq!(status["committed_at"], Value::Null);
    assert!(
        env["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("no source state")),
        "expected a stateless-store warning: {}",
        env["warnings"]
    );
}

#[test]
fn cli_sync_and_status_reject_unknown_or_missing_source() {
    let (_dir, home, tape) = registered_home();
    let envs = envs_for(tape.path());
    let home_s = home.to_str().unwrap();

    for args in [
        vec!["sync"],
        vec!["status"],
        vec!["sync", "--source", "nope"],
        vec!["status", "--source", "nope"],
        vec!["sync", "--source", "taisan-fixture", "--finding", "x"],
        vec!["status", "--source", "taisan-fixture", "--limit", "3"],
        vec!["sync", "--source", "taisan-fixture", "trailing"],
    ] {
        let mut full = vec!["--home", home_s];
        full.extend_from_slice(&args);
        let out = rui(&full, &envs);
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
    }
}

#[test]
fn cli_sync_surfaces_finding_b_body_coverage() {
    let (_dir, home, tape) = registered_home();
    let envs = envs_for(tape.path());
    let home_s = home.to_str().unwrap();

    let out = rui(
        &["--home", home_s, "sync", "--source", "taisan-fixture"],
        &envs,
    );
    assert!(
        out.status.success(),
        "sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = rui(
        &["--home", home_s, "status", "--source", "taisan-fixture"],
        &envs,
    );
    assert!(out.status.success());
    let env = envelope(&out);
    let rows = env["coverage"]["rows"].as_array().unwrap();
    assert!(
        rows.iter().any(|row| {
            row["class"] == "Body"
                && row["scope"]["Revision"]["source_id"] == "finding-b"
                && row["scope"]["Revision"]["revision"] == "r1"
        }),
        "expected finding-b@r1 body coverage: {}",
        env["coverage"]
    );
}

#[test]
fn cli_sync_rejects_emitted_record_missing_required_gap() {
    let (_dir, home, tape) = registered_home();
    let envs = envs_for(tape.path());
    let home_s = home.to_str().unwrap();

    // Strip the finding-b@r1 body gap from the second page of the tape:
    // the emitted record has body: null, so the export is malformed
    // without its exact revision gap.
    let page_path = tape.path().join("export-page-02.json");
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&page_path).unwrap()).unwrap();
    let gaps = doc["envelope"]["result"]["gaps"].as_array_mut().unwrap();
    gaps.retain(|g| {
        !(g["evidence_class"] == "body"
            && g["scope"]["kind"] == "revision"
            && g["scope"]["record"]["source_id"] == "finding-b"
            && g["scope"]["record"]["revision"] == "r1")
    });
    fs::write(&page_path, serde_json::to_string(&doc).unwrap()).unwrap();

    let out = rui(
        &["--home", home_s, "sync", "--source", "taisan-fixture"],
        &envs,
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "no partial document on failure");

    // The failed sync must not have committed a checkpoint.
    let out = rui(
        &["--home", home_s, "status", "--source", "taisan-fixture"],
        &envs,
    );
    assert!(out.status.success());
    let env = envelope(&out);
    let status = &env["bundles"][0];
    assert_eq!(status["synced"], false);
    assert_eq!(status["checkpoint"], Value::Null);
}

#[test]
fn cli_sync_reports_busy_when_lock_held() {
    let (_dir, home, tape) = registered_home();
    let envs = envs_for(tape.path());
    // Hold the exclusive writer lock in this process — the engine's
    // acquire must fail busy rather than wait.
    let guard_home = rui::home::Home::resolve(Some(home.clone()), None, None, None).unwrap();
    let mut lock = HomeLock::open(&guard_home.lock_path()).unwrap();
    let _guard = lock.acquire(LockMode::Exclusive).unwrap();

    let out = rui(
        &[
            "--home",
            home.to_str().unwrap(),
            "sync",
            "--source",
            "taisan-fixture",
        ],
        &envs,
    );
    assert_eq!(out.status.code(), Some(4));
    assert!(out.stdout.is_empty(), "no partial document on failure");
}

#[test]
fn cli_sync_unspawnable_source_is_source_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("rui-home");
    let envs: Vec<(&str, String)> = vec![];
    let home_s = home.to_str().unwrap();
    let out = rui(&["--home", home_s, "init"], &envs);
    assert!(out.status.success());
    let cfg = dir.path().join("source.toml");
    fs::write(&cfg, "[source]\n").unwrap();
    let out = rui(
        &[
            "--home",
            home_s,
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            "/nonexistent/taisan",
            "--config",
            cfg.to_str().unwrap(),
            "--db",
            cfg.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(out.status.success());

    let out = rui(
        &["--home", home_s, "sync", "--source", "taisan-fixture"],
        &envs,
    );
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
}

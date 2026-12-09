use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

fn rui(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rui"))
        .args(args)
        .output()
        .expect("failed to run rui binary")
}

/// Run the binary with a fully controlled environment (no ambient
/// RUI_HOME/HOME/XDG_DATA_HOME leaks).
fn rui_env(args: &[&str], envs: &[(&str, &Path)]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rui"));
    cmd.args(args).env_clear();
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().expect("failed to run rui binary")
}

fn rui_home(home: &Path, args: &[&str]) -> std::process::Output {
    let home_flag = home.to_str().expect("home path is UTF-8");
    let mut full_args = vec!["--home", home_flag];
    full_args.extend_from_slice(args);
    rui_env(&full_args, &[])
}

fn envelope(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout is one JSON document")
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is not UTF-8")
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is not UTF-8")
}

#[test]
fn help_prints_usage_to_stdout() {
    let output = rui(&["--help"]);
    assert!(output.status.success());
    assert!(stdout(&output).contains("Usage: rui"));
    assert!(stderr(&output).is_empty());
}

#[test]
fn version_prints_name_and_version_to_stdout() {
    let output = rui(&["--version"]);
    assert!(output.status.success());
    assert!(stdout(&output).starts_with("rui "));
    assert!(stderr(&output).is_empty());
}

#[test]
fn unknown_flag_is_a_usage_error() {
    let output = rui(&["--wat"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).is_empty());
    assert!(stderr(&output).contains("unrecognized argument"));
}

#[test]
fn usage_error_stderr_is_byte_identical() {
    let output = rui(&["--wat"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).is_empty());
    assert_eq!(
        stderr(&output),
        "error: unrecognized argument `--wat`\nUsage: rui [OPTIONS]\nFor more information, try '--help'.\n"
    );
}

#[test]
fn usage_error_stderr_first_line_matches_outcome_format() {
    let output = rui(&["--wat"]);
    let cli_first_line = stderr(&output).lines().next().unwrap().to_string();

    let mut buf = Vec::new();
    rui::output::Outcome::Error(rui::output::RuiError::usage(
        "unrecognized argument `--wat`",
    ))
    .write_stderr(&mut buf)
    .unwrap();
    let outcome_first_line = String::from_utf8(buf).unwrap().trim_end().to_string();

    assert_eq!(cli_first_line, outcome_first_line);
}

#[cfg(unix)]
#[test]
fn non_utf8_argument_is_a_usage_error() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let arg = OsStr::from_bytes(&[0xff, b'a']);
    let output = Command::new(env!("CARGO_BIN_EXE_rui"))
        .arg(arg)
        .output()
        .expect("failed to run rui binary");
    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).is_empty());
    assert!(stderr(&output).contains("unrecognized argument `<non-UTF-8 argument>`"));
}

#[test]
fn usage_error_exit_code_comes_from_typed_classification() {
    let output = rui(&["--wat"]);
    let expected = rui::output::RuiError::usage("x").exit_code();
    assert_eq!(output.status.code(), Some(i32::from(expected)));
    assert_eq!(expected, 2);
}

fn assert_init_layout(home: &Path) {
    assert!(home.join("config.toml").is_file(), "config.toml");
    assert!(home.join("graph").is_dir(), "graph/");
    assert!(home.join("objects/sha256").is_dir(), "objects/sha256/");
    assert!(home.join("receipts").is_dir(), "receipts/");
    assert!(home.join("staging").is_dir(), "staging/");
    assert!(home.join("lock").is_file(), "lock");
    assert!(
        rui::config::Config::load(&home.join("config.toml"))
            .expect("config.toml parses")
            .source
            .is_none(),
        "fresh init records no source"
    );
}

#[test]
fn init_creates_layout_and_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("rui-home");

    let output = rui_home(&home, &["init"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stderr(&output), "");
    assert_init_layout(&home);

    let doc = envelope(&output);
    assert_eq!(doc["schema_version"], json!("rui-output/1"));
    assert_eq!(doc["answer"]["status"], json!("answered"));
    assert_eq!(doc["source"], Value::Null);
    assert_eq!(doc["query"]["command"], json!("init"));
    assert_eq!(
        doc["query"]["home"],
        json!(home.to_str().expect("home path is UTF-8"))
    );
}

#[test]
fn init_is_idempotent_and_preserves_config() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("rui-home");
    assert_eq!(rui_home(&home, &["init"]).status.code(), Some(0));

    let sentinel = "schema_version = \"rui-config/1\"\noperator_note = \"keep me\"\n";
    std::fs::write(home.join("config.toml"), sentinel).unwrap();

    let output = rui_home(&home, &["init"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stderr(&output), "");
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        sentinel
    );
    assert_init_layout(&home);
}

#[test]
fn home_precedence_is_flag_then_env_then_xdg() {
    let dir = tempfile::tempdir().unwrap();
    let flag_home = dir.path().join("flag-home");
    let env_home = dir.path().join("env-home");
    let xdg_root = dir.path().join("xdg");
    let xdg_home = xdg_root.join("rui");

    // --home beats RUI_HOME.
    let output = rui_env(
        &["init", "--home", flag_home.to_str().expect("UTF-8 path")],
        &[("RUI_HOME", &env_home)],
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(flag_home.join("config.toml").is_file());
    assert!(!env_home.exists());

    // RUI_HOME beats XDG_DATA_HOME.
    let output = rui_env(
        &["init"],
        &[("RUI_HOME", &env_home), ("XDG_DATA_HOME", &xdg_root)],
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(env_home.join("config.toml").is_file());
    assert!(!xdg_home.exists());

    // XDG_DATA_HOME default is `<xdg>/rui`.
    let output = rui_env(&["init"], &[("XDG_DATA_HOME", &xdg_root)]);
    assert_eq!(output.status.code(), Some(0));
    assert!(xdg_home.join("config.toml").is_file());
}

#[test]
fn unresolvable_home_is_a_usage_error() {
    let output = rui_env(&["init"], &[]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("could not determine rui home"));
}

#[test]
fn init_reports_store_error_with_path() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    // A regular file where a directory must live forces a store-layer failure.
    std::fs::write(home.join("graph"), "occupied").unwrap();

    let output = rui_home(&home, &["init"]);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(stdout(&output), "");
    let diag = stderr(&output);
    assert!(diag.contains("failed to create"), "{diag}");
    assert!(diag.contains("graph"), "{diag}");
}

fn initialized_home() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("rui-home");
    assert_eq!(rui_home(&home, &["init"]).status.code(), Some(0));
    (dir, home)
}

#[test]
fn source_add_persists_source_into_config() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let store = dir.path().join("workloop.db");
    std::fs::write(&store, "store\n").unwrap();

    let output = rui_home(
        &home,
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "local",
            "--bin",
            "taisan",
            "--config",
            taisan_config.to_str().expect("UTF-8 path"),
            "--db",
            store.to_str().expect("UTF-8 path"),
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stderr(&output), "");

    let doc = envelope(&output);
    assert_eq!(doc["answer"]["status"], json!("answered"));
    assert_eq!(doc["source"], json!("local"));
    assert_eq!(doc["query"]["command"], json!("source add"));
    assert_eq!(doc["query"]["kind"], json!("taisan"));

    let source = rui::config::Config::load(&home.join("config.toml"))
        .expect("config parses")
        .source
        .expect("source persisted");
    assert_eq!(source.id, "local");
    assert_eq!(source.kind, "taisan");
    assert_eq!(source.bin, "taisan");
    assert_eq!(
        source.config,
        taisan_config
            .canonicalize()
            .unwrap()
            .to_str()
            .expect("canonical path is UTF-8"),
        "config path is stored canonicalized"
    );
    assert_eq!(
        source.db.as_deref(),
        Some(
            store
                .canonicalize()
                .unwrap()
                .to_str()
                .expect("canonical path is UTF-8")
        ),
        "store path is stored canonicalized"
    );
}

#[test]
fn init_and_source_add_emit_the_output_envelope() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();

    let init = rui_home(&home, &["init"]);
    let add = rui_home(
        &home,
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "x",
            "--bin",
            "b",
            "--config",
            taisan_config.to_str().expect("UTF-8 path"),
            "--db",
            taisan_config.to_str().expect("UTF-8 path"),
        ],
    );
    for output in [&init, &add] {
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(stderr(output), "");
        // stdout is exactly one JSON document ending in a single newline.
        assert_eq!(output.stdout.last(), Some(&b'\n'));
        let doc = envelope(output);
        assert_eq!(doc["schema_version"], json!("rui-output/1"));
        assert_eq!(doc["answer"]["status"], json!("answered"));
        assert!(doc["coverage"].is_object());
        assert!(doc["latency"].is_u64());
    }
}

#[test]
fn second_source_add_is_a_usage_error() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let cfg = taisan_config.to_str().expect("UTF-8 path");

    let first = rui_home(
        &home,
        &[
            "source", "add", "taisan", "--id", "a", "--bin", "b", "--config", cfg, "--db", cfg,
        ],
    );
    assert_eq!(first.status.code(), Some(0));
    let config_before = std::fs::read_to_string(home.join("config.toml")).unwrap();

    let second = rui_home(
        &home,
        &[
            "source", "add", "taisan", "--id", "c", "--bin", "d", "--config", cfg, "--db", cfg,
        ],
    );
    assert_eq!(second.status.code(), Some(2));
    assert_eq!(stdout(&second), "");
    let diag = stderr(&second);
    assert!(diag.contains("already registered"), "{diag}");
    assert!(diag.contains("\"a\""), "{diag}");
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        config_before,
        "rejected write leaves config.toml unchanged"
    );
}

#[test]
fn source_add_rejects_bad_input_as_usage_error() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let cfg = taisan_config.to_str().expect("UTF-8 path");
    let missing = dir.path().join("absent.toml").to_str().unwrap().to_owned();

    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec![
                "source",
                "add",
                "taisan",
                "--id",
                "a",
                "--bin",
                "b",
                "--config",
                missing.as_str(),
                "--db",
                cfg,
            ],
            "config file not found",
        ),
        (
            vec![
                "source",
                "add",
                "taisan",
                "--id",
                "a",
                "--bin",
                "b",
                "--config",
                cfg,
                "--db",
                missing.as_str(),
            ],
            "store file not found",
        ),
        (
            vec![
                "source", "add", "bogus", "--id", "a", "--bin", "b", "--config", cfg, "--db", cfg,
            ],
            "unknown source kind",
        ),
        (
            vec![
                "source",
                "add",
                "taisan",
                "--id",
                "a",
                "--bin",
                "b",
                "--config",
                dir.path().to_str().expect("UTF-8 path"),
                "--db",
                cfg,
            ],
            "--config is not a regular file",
        ),
        (
            vec![
                "source",
                "add",
                "taisan",
                "--id",
                "a",
                "--bin",
                "b",
                "--config",
                cfg,
                "--db",
                dir.path().to_str().expect("UTF-8 path"),
            ],
            "--db is not a regular file",
        ),
        (
            vec![
                "source", "add", "taisan", "--id", "", "--bin", "b", "--config", cfg, "--db", cfg,
            ],
            "expected a non-empty value for `--id`",
        ),
        (
            vec![
                "source", "add", "taisan", "--id", "a", "--config", cfg, "--db", cfg,
            ],
            "missing required flag(s) --bin",
        ),
        (
            vec![
                "source", "add", "taisan", "--id", "a", "--bin", "b", "--config", cfg,
            ],
            "missing required flag(s) --db",
        ),
        (vec!["source", "add", "taisan"], "missing required flag"),
        (vec!["init", "--id", "a"], "unexpected flag"),
    ];
    for (args, needle) in cases {
        let output = rui_home(&home, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&output), "", "{args:?}");
        assert!(stderr(&output).contains(needle), "{args:?}");
    }
}

#[test]
fn source_add_on_uninitialized_home_reports_resolved_path() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("uninit-home");
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();

    let output = rui_home(
        &home,
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "a",
            "--bin",
            "b",
            "--config",
            taisan_config.to_str().expect("UTF-8 path"),
            "--db",
            taisan_config.to_str().expect("UTF-8 path"),
        ],
    );
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(stdout(&output), "");
    let diag = stderr(&output);
    assert!(diag.contains("not initialized"), "{diag}");
    assert!(diag.contains("uninit-home"), "{diag}");
}

#[test]
fn source_add_on_malformed_home_fails_without_writes() {
    let (dir, home) = initialized_home();
    std::fs::remove_dir_all(home.join("receipts")).unwrap();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let config_before = std::fs::read_to_string(home.join("config.toml")).unwrap();

    let output = rui_home(
        &home,
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "a",
            "--bin",
            "b",
            "--config",
            taisan_config.to_str().expect("UTF-8 path"),
            "--db",
            taisan_config.to_str().expect("UTF-8 path"),
        ],
    );
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(stdout(&output), "");
    let diag = stderr(&output);
    assert!(diag.contains("malformed"), "{diag}");
    assert!(diag.contains("receipts"), "{diag}");
    // The malformed open wrote nothing: config is byte-identical and
    // receipts/ was not recreated.
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        config_before
    );
    assert!(!home.join("receipts").exists());
}

fn source_add_args(cfg: &Path) -> Vec<&str> {
    vec![
        "source",
        "add",
        "taisan",
        "--id",
        "local",
        "--bin",
        "taisan",
        "--config",
        cfg.to_str().expect("UTF-8 path"),
        "--db",
        cfg.to_str().expect("UTF-8 path"),
    ]
}

#[test]
fn source_add_preserves_unknown_config_keys() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    std::fs::write(
        home.join("config.toml"),
        "schema_version = \"rui-config/1\"\noperator_note = \"keep me\"\n",
    )
    .unwrap();

    let output = rui_home(&home, &source_add_args(&taisan_config));
    assert_eq!(output.status.code(), Some(0));

    let text = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(
        text.contains("operator_note = \"keep me\""),
        "operator key survives source add:\n{text}"
    );
    assert!(text.contains("[source]"), "{text}");
}

#[test]
fn init_preserves_registered_source() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    assert_eq!(
        rui_home(&home, &source_add_args(&taisan_config))
            .status
            .code(),
        Some(0)
    );
    let populated = std::fs::read_to_string(home.join("config.toml")).unwrap();

    let output = rui_home(&home, &["init"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        populated,
        "re-init keeps the registered source"
    );
}

#[test]
fn config_tmp_files_are_cleaned_up() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    assert_eq!(
        rui_home(&home, &source_add_args(&taisan_config))
            .status
            .code(),
        Some(0)
    );

    let leftovers: Vec<_> = std::fs::read_dir(&home)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no tmp files remain: {leftovers:?}");
}

#[test]
fn init_rejects_non_file_config_and_lock() {
    for blocked in ["config.toml", "lock"] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(blocked)).unwrap();

        let output = rui_home(&home, &["init"]);
        assert_eq!(output.status.code(), Some(4), "{blocked}");
        assert_eq!(stdout(&output), "", "{blocked}");
        let diag = stderr(&output);
        assert!(diag.contains("not a regular file"), "{blocked}: {diag}");
        assert!(diag.contains(blocked), "{blocked}: {diag}");
    }
}

#[test]
fn stray_command_flags_and_duplicates_are_usage_errors() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let flag = home.to_str().expect("UTF-8 path");

    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec!["--id", "a"],
            "unexpected flag(s) --id without a command",
        ),
        (
            vec!["--config", "x"],
            "unexpected flag(s) --config without a command",
        ),
        (
            vec!["--db", "x"],
            "unexpected flag(s) --db without a command",
        ),
        (
            vec!["init", "--home", flag, "--home", flag],
            "duplicate flag `--home`",
        ),
        (
            vec!["--id", "a", "--id", "b", "init"],
            "duplicate flag `--id`",
        ),
    ];
    for (args, needle) in cases {
        let output = rui_env(&args, &[]);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&output), "", "{args:?}");
        assert!(stderr(&output).contains(needle), "{args:?}");
    }
}

#[cfg(unix)]
#[test]
fn inaccessible_config_path_reports_access_error() {
    use std::os::unix::fs::PermissionsExt;

    let (dir, home) = initialized_home();
    let locked = dir.path().join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    let taisan_config = locked.join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let store = dir.path().join("workloop.db");
    std::fs::write(&store, "store\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

    let output = rui_home(
        &home,
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "a",
            "--bin",
            "b",
            "--config",
            taisan_config.to_str().expect("UTF-8 path"),
            "--db",
            store.to_str().expect("UTF-8 path"),
        ],
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();

    // The file exists but cannot be stat'ed: it must not be reported as
    // "not found".
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("cannot access --config path"));
}

#[cfg(unix)]
#[test]
fn non_utf8_config_path_is_a_usage_error() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let (dir, home) = initialized_home();
    let bad_dir = dir.path().join("bad");
    std::fs::create_dir_all(&bad_dir).unwrap();
    let bad_file = bad_dir.join(OsStr::from_bytes(b"cfg-\xff.toml"));
    // APFS rejects non-UTF-8 names; where it can be created (Linux ext4),
    // the command must still reject it as non-UTF-8 after canonicalize.
    let _ = std::fs::write(&bad_file, "kind = \"taisan\"\n");
    let store = dir.path().join("workloop.db");
    std::fs::write(&store, "store\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_rui"))
        .args([
            OsStr::new("--home"),
            home.as_os_str(),
            OsStr::new("source"),
            OsStr::new("add"),
            OsStr::new("taisan"),
            OsStr::new("--id"),
            OsStr::new("a"),
            OsStr::new("--bin"),
            OsStr::new("b"),
            OsStr::new("--config"),
            bad_file.as_os_str(),
            OsStr::new("--db"),
            store.as_os_str(),
        ])
        .env_clear()
        .output()
        .expect("failed to run rui binary");
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    let diag = stderr(&output);
    assert!(
        diag.contains("not UTF-8") || diag.contains("config file not found"),
        "{diag}"
    );
}

#[test]
fn source_call_timeout_flag_on_status_is_rejected() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let cfg = taisan_config.to_str().expect("UTF-8 path");

    // Register a source so the command reaches flag validation.
    let _ = rui_home(
        &home,
        &[
            "source", "add", "taisan", "--id", "x", "--bin", "b", "--config", cfg, "--db", cfg,
        ],
    );

    let output = rui_home(
        &home,
        &["status", "--source", "x", "--source-call-timeout", "60"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    let diag = stderr(&output);
    assert!(diag.contains("unexpected flag"), "{diag}");
    assert!(diag.contains("--source-call-timeout"), "{diag}");
}

#[test]
fn source_call_timeout_zero_is_rejected() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let cfg = taisan_config.to_str().expect("UTF-8 path");

    let _ = rui_home(
        &home,
        &[
            "source", "add", "taisan", "--id", "x", "--bin", "b", "--config", cfg, "--db", cfg,
        ],
    );

    let output = rui_home(
        &home,
        &["sync", "--source", "x", "--source-call-timeout", "0"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    let diag = stderr(&output);
    assert!(diag.contains("positive integer"), "{diag}");
}

#[test]
fn source_call_timeout_non_integer_is_rejected() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let cfg = taisan_config.to_str().expect("UTF-8 path");

    let _ = rui_home(
        &home,
        &[
            "source", "add", "taisan", "--id", "x", "--bin", "b", "--config", cfg, "--db", cfg,
        ],
    );

    let output = rui_home(
        &home,
        &["sync", "--source", "x", "--source-call-timeout", "wat"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    let diag = stderr(&output);
    assert!(diag.contains("expected a positive integer"), "{diag}");
}

#[test]
fn source_call_timeout_flag_on_sync_overrides_config() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let cfg = taisan_config.to_str().expect("UTF-8 path");

    let _ = rui_home(
        &home,
        &[
            "source", "add", "taisan", "--id", "x", "--bin", "b", "--config", cfg, "--db", cfg,
        ],
    );

    let canonical_config = taisan_config.to_str().expect("UTF-8 path");
    std::fs::write(
        home.join("config.toml"),
        format!(
            "schema_version = \"rui-config/1\"\n\n[source]\nkind = \"taisan\"\nid = \"x\"\nbin = \"b\"\nconfig = \"{canonical_config}\"\ndb = \"{canonical_config}\"\n\n[limits]\nsource_call_timeout_secs = 10\n"
        ),
    )
    .unwrap();

    // --source-call-timeout 5 should override the config.toml 10s.
    // The sync will fail because `taisan` binary doesn't exist, but the
    // error should be a source error (exit 3), not a usage error.
    let output = rui_home(
        &home,
        &["sync", "--source", "x", "--source-call-timeout", "5"],
    );
    assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
}

#[test]
fn source_call_timeout_env_var_zero_is_rejected() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let canonical_config = taisan_config.to_str().expect("UTF-8 path");

    std::fs::write(
        home.join("config.toml"),
        format!(
            "schema_version = \"rui-config/1\"\n\n[source]\nkind = \"taisan\"\nid = \"x\"\nbin = \"b\"\nconfig = \"{canonical_config}\"\ndb = \"{canonical_config}\"\n\n[limits]\nsource_call_timeout_secs = 10\n"
        ),
    )
    .unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rui"));
    cmd.args([
        "--home",
        home.to_str().expect("UTF-8"),
        "sync",
        "--source",
        "x",
    ])
    .env_clear()
    .env("RUI_SOURCE_CALL_TIMEOUT", "0");
    let output = cmd.output().expect("failed to run rui binary");
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let diag = String::from_utf8_lossy(&output.stderr);
    assert!(diag.contains("RUI_SOURCE_CALL_TIMEOUT"), "{diag}");
    assert!(diag.contains("positive integer"), "{diag}");
}

#[test]
fn source_call_timeout_env_var_non_integer_is_rejected() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let canonical_config = taisan_config.to_str().expect("UTF-8 path");

    std::fs::write(
        home.join("config.toml"),
        format!(
            "schema_version = \"rui-config/1\"\n\n[source]\nkind = \"taisan\"\nid = \"x\"\nbin = \"b\"\nconfig = \"{canonical_config}\"\ndb = \"{canonical_config}\"\n\n[limits]\nsource_call_timeout_secs = 10\n"
        ),
    )
    .unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rui"));
    cmd.args([
        "--home",
        home.to_str().expect("UTF-8"),
        "sync",
        "--source",
        "x",
    ])
    .env_clear()
    .env("RUI_SOURCE_CALL_TIMEOUT", "wat");
    let output = cmd.output().expect("failed to run rui binary");
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let diag = String::from_utf8_lossy(&output.stderr);
    assert!(diag.contains("RUI_SOURCE_CALL_TIMEOUT"), "{diag}");
    assert!(diag.contains("positive integer"), "{diag}");
}

#[test]
fn source_call_timeout_env_var_is_accepted() {
    let (dir, home) = initialized_home();
    let taisan_config = dir.path().join("taisan.toml");
    std::fs::write(&taisan_config, "kind = \"taisan\"\n").unwrap();
    let canonical_config = taisan_config.to_str().expect("UTF-8 path");

    std::fs::write(
        home.join("config.toml"),
        format!(
            "schema_version = \"rui-config/1\"\n\n[source]\nkind = \"taisan\"\nid = \"x\"\nbin = \"b\"\nconfig = \"{canonical_config}\"\ndb = \"{canonical_config}\"\n\n[limits]\nsource_call_timeout_secs = 10\n"
        ),
    )
    .unwrap();

    // RUI_SOURCE_CALL_TIMEOUT=5 should override config.toml 10s.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rui"));
    cmd.args([
        "--home",
        home.to_str().expect("UTF-8"),
        "sync",
        "--source",
        "x",
    ])
    .env_clear()
    .env("RUI_SOURCE_CALL_TIMEOUT", "5");
    let output = cmd.output().expect("failed to run rui binary");
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

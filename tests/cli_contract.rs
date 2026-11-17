use std::process::Command;

fn rui(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rui"))
        .args(args)
        .output()
        .expect("failed to run rui binary")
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
fn unimplemented_subcommand_is_not_silently_accepted() {
    for args in [&["sync"][..], &["recall"][..], &["history"][..]] {
        let output = rui(args);
        assert_eq!(output.status.code(), Some(2), "args: {args:?}");
        assert!(stdout(&output).is_empty(), "args: {args:?}");
        assert!(stderr(&output).contains("unrecognized argument"));
    }
}

#[test]
fn usage_error_exit_code_comes_from_typed_classification() {
    let output = rui(&["--wat"]);
    let expected = rui::output::RuiError::usage("x").exit_code();
    assert_eq!(output.status.code(), Some(i32::from(expected)));
    assert_eq!(expected, 2);
}

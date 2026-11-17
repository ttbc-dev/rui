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

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use crate::output::RuiError;

const NAME: &str = env!("CARGO_PKG_NAME");
const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
rui — local CLI for searching past findings, repair attempts, and verification evidence

Usage: rui [OPTIONS]

Options:
  -h, --help       Print help
  -V, --version    Print version
";

pub fn run<I, S>(args: I, stdout: &mut impl Write, stderr: &mut impl Write) -> ExitCode
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut args = args.into_iter();
    let _program = args.next();

    if let Some(arg) = args.next() {
        let arg: OsString = arg.into();
        match arg.to_str() {
            Some("-h") | Some("--help") => {
                let _ = write!(stdout, "{HELP}");
                return ExitCode::SUCCESS;
            }
            Some("-V") | Some("--version") => {
                let _ = writeln!(stdout, "{NAME} {VERSION}");
                return ExitCode::SUCCESS;
            }
            other => {
                let shown = other.unwrap_or("<non-UTF-8 argument>");
                let err = RuiError::usage(format!("unrecognized argument `{shown}`"));
                let _ = writeln!(stderr, "error: {err}");
                let _ = writeln!(stderr, "Usage: {NAME} [OPTIONS]");
                let _ = writeln!(stderr, "For more information, try '--help'.");
                return ExitCode::from(err.exit_code());
            }
        }
    }

    let _ = write!(stdout, "{HELP}");
    ExitCode::SUCCESS
}

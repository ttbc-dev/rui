use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use crate::config::{Config, SourceConfig};
use crate::home::Home;
use crate::output::{AnswerStatus, Outcome, OutputEnvelope, RuiError};

const NAME: &str = env!("CARGO_PKG_NAME");
const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
rui — local CLI for searching past findings, repair attempts, and verification evidence

Usage: rui [OPTIONS] [COMMAND]

Commands:
  init                     Create the rui home layout
  source add <kind>        Register the evidence source (kind: taisan)

Options:
      --home PATH          rui home directory (env: RUI_HOME; default: XDG data dir)
      --id ID              Source identifier (source add)
      --bin PATH           Source executable (source add)
      --config PATH        Source config file (source add)
  -h, --help               Print help
  -V, --version            Print version
";

enum Command {
    Help,
    Version,
    Init {
        home: Option<PathBuf>,
    },
    SourceAdd {
        home: Option<PathBuf>,
        kind: String,
        id: String,
        bin: String,
        config: PathBuf,
    },
}

pub fn run<I, S>(args: I, stdout: &mut impl Write, stderr: &mut impl Write) -> ExitCode
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let command = match parse(args) {
        Ok(command) => command,
        Err(err) => {
            let _ = writeln!(stderr, "error: {err}");
            let _ = writeln!(stderr, "Usage: {NAME} [OPTIONS]");
            let _ = writeln!(stderr, "For more information, try '--help'.");
            return ExitCode::from(err.exit_code());
        }
    };

    match command {
        Command::Help => {
            let _ = write!(stdout, "{HELP}");
            ExitCode::SUCCESS
        }
        Command::Version => {
            let _ = writeln!(stdout, "{NAME} {VERSION}");
            ExitCode::SUCCESS
        }
        Command::Init { home } => run_command(home, stdout, stderr, |home, query| {
            init_command(home, query)
        }),
        Command::SourceAdd {
            home,
            kind,
            id,
            bin,
            config,
        } => run_command(home, stdout, stderr, |home, query| {
            source_add_command(home, query, &kind, &id, &bin, &config)
        }),
    }
}

fn parse<I, S>(args: I) -> Result<Command, RuiError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter();
    let _program = iter.next();

    let mut positionals: Vec<String> = Vec::new();
    let mut home: Option<PathBuf> = None;
    let mut id: Option<String> = None;
    let mut bin: Option<String> = None;
    let mut config: Option<PathBuf> = None;

    while let Some(arg) = iter.next() {
        let arg: OsString = arg.into();
        match arg.to_str() {
            Some("-h") | Some("--help") => return Ok(Command::Help),
            Some("-V") | Some("--version") => return Ok(Command::Version),
            Some(flag @ "--home") => {
                reject_duplicate(&home, flag)?;
                home = Some(PathBuf::from(flag_value(&mut iter, flag)?));
            }
            Some(flag @ "--id") => {
                reject_duplicate(&id, flag)?;
                id = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--bin") => {
                reject_duplicate(&bin, flag)?;
                bin = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--config") => {
                reject_duplicate(&config, flag)?;
                config = Some(PathBuf::from(flag_value(&mut iter, flag)?));
            }
            Some(other) if other.starts_with('-') => {
                return Err(RuiError::usage(format!("unrecognized argument `{other}`")));
            }
            Some(positional) => positionals.push(positional.to_string()),
            None => {
                return Err(RuiError::usage(
                    "unrecognized argument `<non-UTF-8 argument>`".to_string(),
                ));
            }
        }
    }

    match positionals.as_slice() {
        [] => {
            reject_command_flags(&id, &bin, &config, "without a command")?;
            Ok(Command::Help)
        }
        [cmd] if cmd == "init" => {
            reject_command_flags(&id, &bin, &config, "for `init`")?;
            Ok(Command::Init { home })
        }
        [cmd, extra, ..] if cmd == "init" => {
            Err(RuiError::usage(format!("unrecognized argument `{extra}`")))
        }
        [cmd, sub, kind] if cmd == "source" && sub == "add" => {
            if kind != "taisan" {
                return Err(RuiError::usage(format!(
                    "unknown source kind `{kind}` (expected `taisan`)"
                )));
            }
            let missing = [
                ("--id", id.is_none()),
                ("--bin", bin.is_none()),
                ("--config", config.is_none()),
            ]
            .into_iter()
            .filter(|(_, absent)| *absent)
            .map(|(flag, _)| flag)
            .collect::<Vec<_>>();
            if !missing.is_empty() {
                return Err(RuiError::usage(format!(
                    "missing required flag(s) {} for `source add`",
                    missing.join(", ")
                )));
            }
            Ok(Command::SourceAdd {
                home,
                kind: kind.clone(),
                id: id.unwrap(),
                bin: bin.unwrap(),
                config: config.unwrap(),
            })
        }
        [cmd, sub, _, extra, ..] if cmd == "source" && sub == "add" => {
            Err(RuiError::usage(format!("unrecognized argument `{extra}`")))
        }
        [cmd, sub] if cmd == "source" && sub == "add" => Err(RuiError::usage(
            "expected a source kind for `source add`".to_string(),
        )),
        [cmd, extra, ..] if cmd == "source" => {
            Err(RuiError::usage(format!("unrecognized argument `{extra}`")))
        }
        [cmd] if cmd == "source" => Err(RuiError::usage(
            "expected a subcommand for `source`".to_string(),
        )),
        [first, ..] => Err(RuiError::usage(format!("unrecognized argument `{first}`"))),
    }
}

fn flag_value<S>(iter: &mut impl Iterator<Item = S>, flag: &str) -> Result<OsString, RuiError>
where
    S: Into<OsString>,
{
    let missing = || RuiError::usage(format!("expected a value for `{flag}`"));
    match iter.next() {
        Some(value) => {
            let value: OsString = value.into();
            if value.is_empty() {
                Err(RuiError::usage(format!(
                    "expected a non-empty value for `{flag}`"
                )))
            } else if value.to_str().is_some_and(|s| s.starts_with('-')) {
                Err(missing())
            } else {
                Ok(value)
            }
        }
        None => Err(missing()),
    }
}

fn text_value<S>(iter: &mut impl Iterator<Item = S>, flag: &str) -> Result<String, RuiError>
where
    S: Into<OsString>,
{
    let value = flag_value(iter, flag)?;
    value
        .into_string()
        .map_err(|_| RuiError::usage(format!("expected a UTF-8 value for `{flag}`")))
}

fn reject_duplicate<T>(seen: &Option<T>, flag: &str) -> Result<(), RuiError> {
    if seen.is_some() {
        Err(RuiError::usage(format!("duplicate flag `{flag}`")))
    } else {
        Ok(())
    }
}

fn reject_command_flags(
    id: &Option<String>,
    bin: &Option<String>,
    config: &Option<PathBuf>,
    context: &str,
) -> Result<(), RuiError> {
    let used = [
        ("--id", id.is_some()),
        ("--bin", bin.is_some()),
        ("--config", config.is_some()),
    ]
    .into_iter()
    .filter(|(_, present)| *present)
    .map(|(flag, _)| flag)
    .collect::<Vec<_>>();
    if used.is_empty() {
        Ok(())
    } else {
        Err(RuiError::usage(format!(
            "unexpected flag(s) {} {context}",
            used.join(", ")
        )))
    }
}

/// Resolve the home, run the command and emit its [`Outcome`]. Command
/// failures write diagnostics on stderr; successful answers write exactly
/// one JSON envelope on stdout.
fn run_command<F>(
    home_flag: Option<PathBuf>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
    f: F,
) -> ExitCode
where
    F: FnOnce(
        &Home,
        serde_json::Map<String, serde_json::Value>,
    ) -> Result<OutputEnvelope, RuiError>,
{
    let start = Instant::now();
    let outcome = match Home::resolve_env(home_flag).and_then(|home| {
        let query = base_query(&home);
        f(&home, query)
    }) {
        Ok(mut envelope) => {
            envelope.latency = start.elapsed().into();
            Outcome::Answer(envelope)
        }
        Err(err) => Outcome::Error(err),
    };
    if let Err(e) = outcome.write_stdout(stdout) {
        // Internal I/O failure, outside the five contract exit classes.
        let _ = writeln!(stderr, "error: failed to write output: {e}");
        return ExitCode::from(1);
    }
    let _ = outcome.write_stderr(stderr);
    ExitCode::from(outcome.exit_code())
}

fn base_query(home: &Home) -> serde_json::Map<String, serde_json::Value> {
    let mut query = serde_json::Map::new();
    query.insert(
        "home".to_string(),
        serde_json::Value::String(home.path().display().to_string()),
    );
    query
}

fn init_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
) -> Result<OutputEnvelope, RuiError> {
    home.init()?;
    query.insert("command".to_string(), "init".into());
    Ok(OutputEnvelope::new(query, None, AnswerStatus::Answered))
}

fn source_add_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
    kind: &str,
    id: &str,
    bin: &str,
    config_path: &std::path::Path,
) -> Result<OutputEnvelope, RuiError> {
    match config_path.try_exists() {
        Ok(true) => {}
        Ok(false) => {
            return Err(RuiError::usage(format!(
                "config file not found: {}",
                config_path.display()
            )));
        }
        Err(e) => {
            return Err(RuiError::usage(format!(
                "cannot access --config path {}: {e}",
                config_path.display()
            )));
        }
    }
    let is_file = config_path.metadata().map(|m| m.is_file()).map_err(|e| {
        RuiError::usage(format!(
            "cannot access --config path {}: {e}",
            config_path.display()
        ))
    })?;
    if !is_file {
        return Err(RuiError::usage(format!(
            "--config is not a regular file: {}",
            config_path.display()
        )));
    }
    let canonical = config_path.canonicalize().map_err(|e| {
        RuiError::store(format!(
            "failed to resolve config file {}: {e}",
            config_path.display()
        ))
    })?;
    let canonical_text = canonical.to_str().ok_or_else(|| {
        RuiError::usage(format!(
            "--config path is not UTF-8: {}",
            config_path.display()
        ))
    })?;

    home.validate()?;
    let config_file = home.config_path();
    let mut config = Config::load(&config_file)?;
    config.register_source(SourceConfig {
        kind: kind.to_string(),
        id: id.to_string(),
        bin: bin.to_string(),
        config: canonical_text.to_string(),
    })?;
    config.store(&config_file)?;

    query.insert("command".to_string(), "source add".into());
    query.insert("kind".to_string(), kind.into());
    query.insert("id".to_string(), id.into());
    Ok(OutputEnvelope::new(
        query,
        Some(id.to_string()),
        AnswerStatus::Answered,
    ))
}

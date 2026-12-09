use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use crate::config::{Config, SourceConfig};
use crate::graph::GraphStore;
use crate::home::Home;
use crate::lock::{HomeLock, LockMode};
use crate::output::{AnswerStatus, Outcome, OutputEnvelope, RuiError};
use crate::query::{self, HistoryQuery};
use crate::source;
use crate::sync;

const NAME: &str = env!("CARGO_PKG_NAME");
const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
rui — local CLI for searching past findings, repair attempts, and verification evidence

Usage: rui [OPTIONS] [COMMAND]

Commands:
  init                     Create the rui home layout
  source add <kind>        Register the evidence source (kind: taisan)
  history                  Repair attempts and verifications for a finding
  recall                   Findings matching an invariant or category, with their repair evidence
  explain                  One record's typed view, citations and incident edges
  sync                     Pull the source's evidence and commit it to the index
  status                   Show the committed index state and coverage

Options:
      --home PATH          rui home directory (env: RUI_HOME; default: XDG data dir)
      --id ID              Source identifier (source add)
      --bin PATH           Source executable (source add)
      --config PATH        Source config file (source add)
      --db PATH            Producer store path (source add)
      --source ID          Registered source id (history, recall, explain, sync, status)
      --finding KEY        Finding's source finding key (history)
      --invariant ID       Invariant id to match findings by (recall; exclusive with --category)
      --category CATEGORY  Finding category to match (recall; exclusive with --invariant)
      --record KEY         Record's source id (explain)
      --limit N            Maximum answer bundles 1-20 (history, recall; default 5)
      --source-call-timeout SECONDS  Override per-call source timeout (sync; env: RUI_SOURCE_CALL_TIMEOUT)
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
        db: PathBuf,
    },
    History {
        home: Option<PathBuf>,
        source: String,
        finding: String,
        limit: usize,
    },
    Recall {
        home: Option<PathBuf>,
        source: String,
        target: RecallMatch,
        limit: usize,
    },
    Explain {
        home: Option<PathBuf>,
        source: String,
        record: String,
    },
    Sync {
        home: Option<PathBuf>,
        source: String,
        source_call_timeout: Option<u64>,
    },
    Status {
        home: Option<PathBuf>,
        source: String,
    },
}

/// The `recall` match selector — exactly one flag, resolved at parse time.
enum RecallMatch {
    Invariant(String),
    Category(String),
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
            db,
        } => run_command(home, stdout, stderr, |home, query| {
            source_add_command(home, query, &kind, &id, &bin, &config, &db)
        }),
        Command::History {
            home,
            source,
            finding,
            limit,
        } => run_command(home, stdout, stderr, |home, query| {
            history_command(home, query, &source, &finding, limit)
        }),
        Command::Recall {
            home,
            source,
            target,
            limit,
        } => run_command(home, stdout, stderr, |home, query| {
            let target = match &target {
                RecallMatch::Invariant(id) => query::RecallTarget::Invariant(id.as_str()),
                RecallMatch::Category(cat) => query::RecallTarget::Category(cat.as_str()),
            };
            recall_command(home, query, &source, target, limit)
        }),
        Command::Explain {
            home,
            source,
            record,
        } => run_command(home, stdout, stderr, |home, query| {
            explain_command(home, query, &source, &record)
        }),
        Command::Sync {
            home,
            source,
            source_call_timeout,
        } => run_command(home, stdout, stderr, |home, query| {
            sync_command(home, query, &source, source_call_timeout)
        }),
        Command::Status { home, source } => run_command(home, stdout, stderr, |home, query| {
            status_command(home, query, &source)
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
    let mut db: Option<PathBuf> = None;
    let mut source: Option<String> = None;
    let mut finding: Option<String> = None;
    let mut invariant: Option<String> = None;
    let mut category: Option<String> = None;
    let mut record: Option<String> = None;
    let mut limit: Option<String> = None;
    let mut source_call_timeout: Option<u64> = None;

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
            Some(flag @ "--db") => {
                reject_duplicate(&db, flag)?;
                db = Some(PathBuf::from(flag_value(&mut iter, flag)?));
            }
            Some(flag @ "--source") => {
                reject_duplicate(&source, flag)?;
                source = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--finding") => {
                reject_duplicate(&finding, flag)?;
                finding = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--invariant") => {
                reject_duplicate(&invariant, flag)?;
                invariant = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--category") => {
                reject_duplicate(&category, flag)?;
                category = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--record") => {
                reject_duplicate(&record, flag)?;
                record = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--limit") => {
                reject_duplicate(&limit, flag)?;
                limit = Some(text_value(&mut iter, flag)?);
            }
            Some(flag @ "--source-call-timeout") => {
                reject_duplicate(&source_call_timeout, flag)?;
                let raw = text_value(&mut iter, flag)?;
                let secs: u64 = raw.parse().map_err(|_| {
                    RuiError::usage(format!(
                        "invalid --source-call-timeout `{raw}`: expected a positive integer"
                    ))
                })?;
                if secs == 0 {
                    return Err(RuiError::usage(
                        "--source-call-timeout must be a positive integer".to_string(),
                    ));
                }
                source_call_timeout = Some(secs);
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
            reject_command_flags(
                &[
                    ("--id", id.is_some()),
                    ("--bin", bin.is_some()),
                    ("--config", config.is_some()),
                    ("--db", db.is_some()),
                    ("--source", source.is_some()),
                    ("--finding", finding.is_some()),
                    ("--invariant", invariant.is_some()),
                    ("--category", category.is_some()),
                    ("--record", record.is_some()),
                    ("--limit", limit.is_some()),
                ],
                "without a command",
            )?;
            Ok(Command::Help)
        }
        [cmd] if cmd == "init" => {
            reject_command_flags(
                &[
                    ("--id", id.is_some()),
                    ("--bin", bin.is_some()),
                    ("--config", config.is_some()),
                    ("--db", db.is_some()),
                    ("--source", source.is_some()),
                    ("--finding", finding.is_some()),
                    ("--invariant", invariant.is_some()),
                    ("--category", category.is_some()),
                    ("--record", record.is_some()),
                    ("--limit", limit.is_some()),
                ],
                "for `init`",
            )?;
            Ok(Command::Init { home })
        }
        [cmd] if cmd == "history" => {
            reject_command_flags(
                &[
                    ("--id", id.is_some()),
                    ("--bin", bin.is_some()),
                    ("--config", config.is_some()),
                    ("--db", db.is_some()),
                    ("--invariant", invariant.is_some()),
                    ("--category", category.is_some()),
                    ("--record", record.is_some()),
                ],
                "for `history`",
            )?;
            let missing = [
                ("--source", source.is_none()),
                ("--finding", finding.is_none()),
            ]
            .into_iter()
            .filter(|(_, absent)| *absent)
            .map(|(flag, _)| flag)
            .collect::<Vec<_>>();
            if !missing.is_empty() {
                return Err(RuiError::usage(format!(
                    "missing required flag(s) {} for `history`",
                    missing.join(", ")
                )));
            }
            let limit = parse_limit(limit.as_deref())?;
            Ok(Command::History {
                home,
                source: source.unwrap(),
                finding: finding.unwrap(),
                limit,
            })
        }
        [cmd] if cmd == "recall" => {
            reject_command_flags(
                &[
                    ("--id", id.is_some()),
                    ("--bin", bin.is_some()),
                    ("--config", config.is_some()),
                    ("--db", db.is_some()),
                    ("--finding", finding.is_some()),
                    ("--record", record.is_some()),
                ],
                "for `recall`",
            )?;
            let Some(source) = source else {
                return Err(RuiError::usage(
                    "missing required flag --source for `recall`".to_string(),
                ));
            };
            let target = match (invariant, category) {
                (Some(id), None) => RecallMatch::Invariant(id),
                (None, Some(cat)) => RecallMatch::Category(cat),
                (Some(_), Some(_)) => {
                    return Err(RuiError::usage(
                        "--invariant and --category are mutually exclusive".to_string(),
                    ));
                }
                (None, None) => {
                    return Err(RuiError::usage(
                        "exactly one of --invariant or --category is required".to_string(),
                    ));
                }
            };
            let limit = parse_limit(limit.as_deref())?;
            Ok(Command::Recall {
                home,
                source,
                target,
                limit,
            })
        }
        [cmd] if cmd == "explain" => {
            reject_command_flags(
                &[
                    ("--id", id.is_some()),
                    ("--bin", bin.is_some()),
                    ("--config", config.is_some()),
                    ("--db", db.is_some()),
                    ("--finding", finding.is_some()),
                    ("--invariant", invariant.is_some()),
                    ("--category", category.is_some()),
                    ("--limit", limit.is_some()),
                ],
                "for `explain`",
            )?;
            let missing = [
                ("--source", source.is_none()),
                ("--record", record.is_none()),
            ]
            .into_iter()
            .filter(|(_, absent)| *absent)
            .map(|(flag, _)| flag)
            .collect::<Vec<_>>();
            if !missing.is_empty() {
                return Err(RuiError::usage(format!(
                    "missing required flag(s) {} for `explain`",
                    missing.join(", ")
                )));
            }
            Ok(Command::Explain {
                home,
                source: source.unwrap(),
                record: record.unwrap(),
            })
        }
        [cmd] if cmd == "sync" => {
            reject_command_flags(
                &[
                    ("--id", id.is_some()),
                    ("--bin", bin.is_some()),
                    ("--config", config.is_some()),
                    ("--db", db.is_some()),
                    ("--finding", finding.is_some()),
                    ("--invariant", invariant.is_some()),
                    ("--category", category.is_some()),
                    ("--record", record.is_some()),
                    ("--limit", limit.is_some()),
                ],
                "for `sync`",
            )?;
            if source.is_none() {
                return Err(RuiError::usage(
                    "missing required flag --source for `sync`".to_string(),
                ));
            }
            Ok(Command::Sync {
                home,
                source: source.unwrap(),
                source_call_timeout,
            })
        }
        [cmd] if cmd == "status" => {
            reject_command_flags(
                &[
                    ("--id", id.is_some()),
                    ("--bin", bin.is_some()),
                    ("--config", config.is_some()),
                    ("--db", db.is_some()),
                    ("--finding", finding.is_some()),
                    ("--invariant", invariant.is_some()),
                    ("--category", category.is_some()),
                    ("--record", record.is_some()),
                    ("--limit", limit.is_some()),
                    ("--source-call-timeout", source_call_timeout.is_some()),
                ],
                "for `status`",
            )?;
            if source.is_none() {
                return Err(RuiError::usage(
                    "missing required flag --source for `status`".to_string(),
                ));
            }
            Ok(Command::Status {
                home,
                source: source.unwrap(),
            })
        }
        [cmd, extra, ..]
            if cmd == "history"
                || cmd == "recall"
                || cmd == "explain"
                || cmd == "sync"
                || cmd == "status" =>
        {
            Err(RuiError::usage(format!("unrecognized argument `{extra}`")))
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
            reject_command_flags(
                &[
                    ("--source", source.is_some()),
                    ("--finding", finding.is_some()),
                    ("--invariant", invariant.is_some()),
                    ("--category", category.is_some()),
                    ("--record", record.is_some()),
                    ("--limit", limit.is_some()),
                ],
                "for `source add`",
            )?;
            let missing = [
                ("--id", id.is_none()),
                ("--bin", bin.is_none()),
                ("--config", config.is_none()),
                ("--db", db.is_none()),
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
                db: db.unwrap(),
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

/// Reject flags that do not belong to the parsed command. `flags` lists
/// `(flag name, was supplied)` pairs for every flag the command does not
/// accept.
/// Parse `--limit`: default 5, valid range 1..=MAX_BUNDLES (plan §8).
fn parse_limit(raw: Option<&str>) -> Result<usize, RuiError> {
    match raw {
        None => Ok(query::DEFAULT_BUNDLES),
        Some(raw) => {
            let n: usize = raw.parse().map_err(|_| {
                RuiError::usage(format!("invalid --limit `{raw}`: expected a number"))
            })?;
            if !(1..=query::MAX_BUNDLES).contains(&n) {
                return Err(RuiError::usage(format!(
                    "--limit must be 1..={}, got {n}",
                    query::MAX_BUNDLES
                )));
            }
            Ok(n)
        }
    }
}

fn reject_command_flags(flags: &[(&str, bool)], context: &str) -> Result<(), RuiError> {
    let used: Vec<&str> = flags
        .iter()
        .filter(|(_, present)| *present)
        .map(|(flag, _)| *flag)
        .collect();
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

/// Check that a registration-time path flag names an accessible,
/// regular file and return its canonical UTF-8 form. Storing the
/// canonical path keeps later source calls independent of the
/// caller's working directory.
fn canonical_file_arg(path: &std::path::Path, flag: &str, noun: &str) -> Result<String, RuiError> {
    match path.try_exists() {
        Ok(true) => {}
        Ok(false) => {
            return Err(RuiError::usage(format!(
                "{noun} not found: {}",
                path.display()
            )));
        }
        Err(e) => {
            return Err(RuiError::usage(format!(
                "cannot access {flag} path {}: {e}",
                path.display()
            )));
        }
    }
    let is_file = path.metadata().map(|m| m.is_file()).map_err(|e| {
        RuiError::usage(format!("cannot access {flag} path {}: {e}", path.display()))
    })?;
    if !is_file {
        return Err(RuiError::usage(format!(
            "{flag} is not a regular file: {}",
            path.display()
        )));
    }
    let canonical = path.canonicalize().map_err(|e| {
        RuiError::store(format!("failed to resolve {noun} {}: {e}", path.display()))
    })?;
    canonical
        .to_str()
        .map(str::to_string)
        .ok_or_else(|| RuiError::usage(format!("{flag} path is not UTF-8: {}", path.display())))
}

fn source_add_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
    kind: &str,
    id: &str,
    bin: &str,
    config_path: &std::path::Path,
    db_path: &std::path::Path,
) -> Result<OutputEnvelope, RuiError> {
    let canonical_text = canonical_file_arg(config_path, "--config", "config file")?;
    // The store path is declared at registration: it must already be a
    // real file — the producer auto-creates an empty store for a
    // missing path (taisan#546), which must never be reachable.
    let canonical_db = canonical_file_arg(db_path, "--db", "store file")?;

    home.validate()?;
    let config_file = home.config_path();
    let mut config = Config::load(&config_file)?;
    config.register_source(SourceConfig {
        kind: kind.to_string(),
        id: id.to_string(),
        bin: bin.to_string(),
        config: canonical_text.to_string(),
        db: Some(canonical_db),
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

/// `rui history --source ID --finding KEY [--limit N]`: repair attempts
/// for a finding plus their bound and declared-unbound verifications,
/// answered from the last committed index only. The command takes the
/// shared home lock (read commands conflict with a running sync, per
/// the architecture lock table) and opens the store read-only, so a
/// query never writes the home.
fn history_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
    source: &str,
    finding: &str,
    limit: usize,
) -> Result<OutputEnvelope, RuiError> {
    home.validate()?;
    let mut home_lock = HomeLock::open(&home.lock_path())?;
    let _guard = home_lock.acquire(LockMode::Shared)?;
    resolve_registered_source(&Config::load(&home.config_path())?, source)?;

    query.insert("command".to_string(), "history".into());
    query.insert("finding".to_string(), finding.into());
    query.insert("limit".to_string(), serde_json::Value::from(limit as u64));

    // A home that was initialized but never synced has an empty `graph/`:
    // relate's read-only open refuses missing stores, and an empty index
    // is the honest `unanswerable` state rather than an error.
    let report = read_graph(home, |store| {
        query::history(store, &HistoryQuery { finding, limit })
    })?;
    report_envelope(query, source, report)
}

/// `rui recall --source ID (--invariant ID | --category CAT) [--limit N]`:
/// findings matching the anchor plus their repair-attempt evidence —
/// read-only under the shared home lock, same as `history`.
fn recall_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
    source: &str,
    target: query::RecallTarget<'_>,
    limit: usize,
) -> Result<OutputEnvelope, RuiError> {
    home.validate()?;
    let mut home_lock = HomeLock::open(&home.lock_path())?;
    let _guard = home_lock.acquire(LockMode::Shared)?;
    resolve_registered_source(&Config::load(&home.config_path())?, source)?;

    query.insert("command".to_string(), "recall".into());
    match &target {
        query::RecallTarget::Invariant(id) => {
            query.insert("invariant".to_string(), (*id).into());
        }
        query::RecallTarget::Category(cat) => {
            query.insert("category".to_string(), (*cat).into());
        }
    }
    query.insert("limit".to_string(), serde_json::Value::from(limit as u64));

    let report = read_graph(home, |store| {
        query::recall(store, &query::RecallQuery { target, limit })
    })?;
    report_envelope(query, source, report)
}

/// `rui explain --source ID --record KEY`: one record's typed view,
/// provenance, resolvable artifact locators and incident edges —
/// read-only under the shared home lock, same as `history`/`recall`.
fn explain_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
    source: &str,
    record: &str,
) -> Result<OutputEnvelope, RuiError> {
    home.validate()?;
    let mut home_lock = HomeLock::open(&home.lock_path())?;
    let _guard = home_lock.acquire(LockMode::Shared)?;
    resolve_registered_source(&Config::load(&home.config_path())?, source)?;

    query.insert("command".to_string(), "explain".into());
    query.insert("record".to_string(), record.into());

    let objects_root = home.path().join("objects/sha256");
    let report = read_graph(home, |store| {
        query::explain(store, &objects_root, &query::ExplainQuery { record })
    })?;
    report_envelope(query, source, report)
}

/// `rui sync --source ID [--source-call-timeout SECS]`: run the evidence pipeline for the one
/// registered source and commit the result. The engine takes the
/// exclusive home lock itself — a conflicting lock surfaces as the busy
/// exit class.
fn sync_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
    source: &str,
    source_call_timeout: Option<u64>,
) -> Result<OutputEnvelope, RuiError> {
    home.validate()?;
    let config_path = home.config_path();
    let config = Config::load(&config_path)?;
    let registered = resolve_registered_source(&config, source)?;

    // CLI flag and RUI_SOURCE_CALL_TIMEOUT env var override config.toml.
    let mut limits = config.limits;
    if let Some(secs) = source_call_timeout {
        limits.source_call_timeout = std::time::Duration::from_secs(secs);
    } else if let Ok(env_secs) = std::env::var("RUI_SOURCE_CALL_TIMEOUT") {
        let secs: u64 = env_secs.parse().map_err(|_| {
            RuiError::usage(format!(
                "invalid RUI_SOURCE_CALL_TIMEOUT `{env_secs}`: expected a positive integer"
            ))
        })?;
        if secs == 0 {
            return Err(RuiError::usage(
                "RUI_SOURCE_CALL_TIMEOUT must be a positive integer".to_string(),
            ));
        }
        limits.source_call_timeout = std::time::Duration::from_secs(secs);
    }

    query.insert("command".to_string(), "sync".into());

    // A registration without a declared store predates `--db` — fail
    // explicitly rather than letting the producer resolve its default
    // store relative to this process's working directory. `source add`
    // never registers a second source, so the recovery removes the
    // registration before re-adding it with `--db`.
    let db = registered.db.clone().ok_or_else(|| {
        RuiError::store(format!(
            "registered source `{source}` declares no store path; remove the `[source]` table from {} and re-register with the original --id/--bin/--config values plus `--db PATH`",
            config_path.display()
        ))
    })?;
    let mut process = source::ProcessSource::new(
        registered.bin.clone(),
        registered.config.clone(),
        db,
        limits.export_json_bytes,
    );
    let report = sync::sync(home, &mut process, &limits)?;

    let mut envelope = OutputEnvelope::new(query, Some(source.to_string()), AnswerStatus::Answered);
    envelope.last_sync = Some(report.checkpoint.clone());
    envelope.coverage.insert(
        "rows".to_string(),
        serde_json::to_value(&report.coverage)
            .map_err(|e| RuiError::store(format!("serialize coverage: {e}")))?,
    );
    envelope.bundles = vec![
        serde_json::to_value(&report)
            .map_err(|e| RuiError::store(format!("serialize sync report: {e}")))?,
    ];
    Ok(envelope)
}

/// `rui status --source ID`: the committed index state — home and source
/// identity, the last committed checkpoint and declared coverage.
/// Read-only under the shared home lock; a never-synced home answers
/// with `synced: false` and empty coverage rather than an error.
fn status_command(
    home: &Home,
    mut query: serde_json::Map<String, serde_json::Value>,
    source: &str,
) -> Result<OutputEnvelope, RuiError> {
    home.validate()?;
    let mut home_lock = HomeLock::open(&home.lock_path())?;
    let _guard = home_lock.acquire(LockMode::Shared)?;
    let config = Config::load(&home.config_path())?;
    let registered = resolve_registered_source(&config, source)?;

    query.insert("command".to_string(), "status".into());

    let graph_dir = home.path().join("graph");
    let empty = graph_dir
        .read_dir()
        .map_err(|e| RuiError::store(format!("read graph dir: {e}")))?
        .next()
        .is_none();

    let mut status = serde_json::json!({
        "home": home.path().display().to_string(),
        "source": {
            "id": registered.id,
            "kind": registered.kind,
            "bin": registered.bin,
            "config": registered.config,
            "db": registered.db,
        },
        "synced": false,
        "checkpoint": null,
        "installation_id": null,
        "store_epoch": null,
        "snapshot_seq": null,
        "committed_at": null,
    });
    let mut coverage_rows: Vec<crate::model::Coverage> = Vec::new();
    let mut last_sync: Option<String> = None;
    let mut warnings: Vec<String> = Vec::new();
    if !empty {
        let store = GraphStore::open_read_only(&graph_dir)?;
        coverage_rows = store.coverage()?;
        match store.source_state()? {
            Some(state) => {
                status["synced"] = serde_json::Value::Bool(true);
                status["checkpoint"] = serde_json::Value::from(state.checkpoint.clone());
                status["installation_id"] = serde_json::Value::from(state.installation_id);
                status["store_epoch"] = serde_json::Value::from(state.store_epoch);
                status["snapshot_seq"] = serde_json::Value::from(state.snapshot_seq);
                status["committed_at"] = serde_json::Value::from(state.last_sync);
                last_sync = Some(state.checkpoint);
            }
            // A non-empty store with no committed source state is an
            // anomaly — report it honestly rather than claiming synced
            // or hiding the coverage rows it does hold.
            None => warnings.push(
                "committed index has content but no source state — checkpoint unavailable"
                    .to_string(),
            ),
        }
    }

    let mut envelope = OutputEnvelope::new(query, Some(source.to_string()), AnswerStatus::Answered);
    envelope.last_sync = last_sync;
    envelope.bundles = vec![status];
    envelope.warnings = warnings;
    envelope.coverage.insert(
        "rows".to_string(),
        serde_json::to_value(&coverage_rows)
            .map_err(|e| RuiError::store(format!("serialize coverage: {e}")))?,
    );
    Ok(envelope)
}

/// Resolve the registered source or fail as a usage error — the same
/// contract for every command that takes `--source`.
fn resolve_registered_source<'a>(
    config: &'a Config,
    source: &str,
) -> Result<&'a SourceConfig, RuiError> {
    match config.source.as_ref() {
        Some(registered) if registered.id == source => Ok(registered),
        Some(registered) => Err(RuiError::usage(format!(
            "unknown source `{source}` (registered: `{}`)",
            registered.id
        ))),
        None => Err(RuiError::usage(
            "no source registered: run `rui source add` first".to_string(),
        )),
    }
}

/// Open the committed index read-only and run one query over it, or
/// answer `unanswerable` when no sync has ever committed.
fn read_graph(
    home: &Home,
    run: impl FnOnce(&GraphStore) -> Result<query::HistoryReport, RuiError>,
) -> Result<query::HistoryReport, RuiError> {
    let graph_dir = home.path().join("graph");
    let empty = graph_dir
        .read_dir()
        .map_err(|e| RuiError::store(format!("read graph dir: {e}")))?
        .next()
        .is_none();
    if empty {
        return Ok(query::no_index_report());
    }
    let store = GraphStore::open_read_only(&graph_dir)?;
    run(&store)
}

/// The §8 envelope around a resolved answer report.
fn report_envelope(
    query: serde_json::Map<String, serde_json::Value>,
    source: &str,
    report: query::HistoryReport,
) -> Result<OutputEnvelope, RuiError> {
    let mut envelope = OutputEnvelope::new(query, Some(source.to_string()), report.status);
    envelope.last_sync = report.last_sync;
    envelope.bundles = report.bundles;
    envelope.missing_conditions = report.missing_conditions;
    envelope.warnings = report.warnings;
    envelope.truncated = report.truncated;
    envelope.dropped_bundles = report.dropped_bundles;
    envelope.rows_inspected = report.rows_inspected;
    envelope.coverage.insert(
        "rows".to_string(),
        serde_json::to_value(&report.coverage)
            .map_err(|e| RuiError::store(format!("serialize coverage: {e}")))?,
    );
    Ok(envelope)
}

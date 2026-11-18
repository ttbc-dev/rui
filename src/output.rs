//! Versioned JSON output envelope and exit-code classification.
//!
//! Contract: `docs/project-plan.md` section 8. A command that completes an
//! answer writes exactly one [`OutputEnvelope`] JSON document to stdout and
//! exits 0; a failure is a [`RuiError`] reported on stderr under a typed
//! [`ExitClass`]. Diagnostics never appear on stdout and an answer never
//! writes to stderr.

use serde::{Serialize, Serializer};
use std::fmt;
use std::io::{self, Write};
use std::time::Duration;

/// Version tag of the output envelope contract.
pub const SCHEMA_VERSION: &str = "rui-output/1";

/// Serialized form of [`SCHEMA_VERSION`]; the only constructible value, so a
/// wrong version string cannot be emitted by accident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaVersion;

impl Serialize for SchemaVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(SCHEMA_VERSION)
    }
}

/// Status of a completed answer (project plan section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerStatus {
    /// The query was answered with complete grounds.
    Answered,
    /// Candidates exist but lack repairs or verifications.
    Incomplete,
    /// Nothing matched within the known search scope.
    Abstained,
    /// The queried finding is absent from the records.
    Unanswerable,
}

/// The `answer` member of the envelope.
#[derive(Debug, Clone, Serialize)]
pub struct Answer {
    pub status: AnswerStatus,
}

/// Wall-clock latency of a query, always serialized as an integer count of
/// milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Latency(u64);

impl Latency {
    /// Zero latency.
    pub const ZERO: Self = Self(0);

    /// Latency from an explicit millisecond count.
    pub fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// The latency in milliseconds.
    pub fn as_millis(self) -> u64 {
        self.0
    }
}

impl From<Duration> for Latency {
    fn from(duration: Duration) -> Self {
        Self(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
    }
}

/// The versioned JSON document every answering command writes to stdout.
/// Field order is part of the contract and pinned by the golden test.
#[derive(Debug, Clone, Serialize)]
pub struct OutputEnvelope {
    pub schema_version: SchemaVersion,
    /// JSON object echoing the query parameters that produced this answer.
    pub query: serde_json::Map<String, serde_json::Value>,
    /// Identifier of the source the answer is scoped to, if any. Commands
    /// that do not operate on a registered source (e.g. `init`) emit null.
    pub source: Option<String>,
    /// Opaque identifier of the last completed sync point, if any.
    pub last_sync: Option<String>,
    /// Per-scope coverage object; its concrete shape is fixed by the sync work.
    pub coverage: serde_json::Map<String, serde_json::Value>,
    pub warnings: Vec<String>,
    pub answer: Answer,
    /// Evidence bundles; the item shape is fixed by the retrieval work.
    pub bundles: Vec<serde_json::Value>,
    pub missing_conditions: Vec<String>,
    pub truncated: bool,
    pub dropped_bundles: u64,
    pub rows_inspected: u64,
    pub latency: Latency,
}

impl OutputEnvelope {
    /// An envelope for a completed answer with empty result sets and zeroed
    /// counters; callers fill in the populated fields afterwards.
    pub fn new(
        query: serde_json::Map<String, serde_json::Value>,
        source: Option<String>,
        status: AnswerStatus,
    ) -> Self {
        Self {
            schema_version: SchemaVersion,
            query,
            source,
            last_sync: None,
            coverage: serde_json::Map::new(),
            warnings: Vec::new(),
            answer: Answer { status },
            bundles: Vec::new(),
            missing_conditions: Vec::new(),
            truncated: false,
            dropped_bundles: 0,
            rows_inspected: 0,
            latency: Latency::ZERO,
        }
    }
}

/// Process exit-code classes fixed by project plan section 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitClass {
    /// A normal answer of any status — exit 0.
    Success,
    /// Usage or schema errors — exit 2.
    Usage,
    /// Source unavailable or timed out — exit 3.
    Source,
    /// Store failure or busy — exit 4.
    Store,
    /// Conflicting revisions or digest mismatch — exit 5.
    Conflict,
}

impl ExitClass {
    /// The process exit code for this class.
    pub fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Usage => 2,
            Self::Source => 3,
            Self::Store => 4,
            Self::Conflict => 5,
        }
    }
}

/// A typed failure. The variant alone determines the [`ExitClass`]; the
/// message is a human-readable diagnostic and never affects classification.
#[derive(Debug)]
pub enum RuiError {
    /// Malformed command line — exit 2.
    Usage(String),
    /// Input failed schema validation — exit 2.
    Schema(String),
    /// The evidence source could not be reached — exit 3.
    SourceUnavailable(String),
    /// A source call exceeded its deadline — exit 3.
    SourceTimeout(String),
    /// The local store failed — exit 4.
    Store(String),
    /// The store is locked by another process — exit 4.
    Busy(String),
    /// Conflicting source revisions or identities — exit 5.
    Conflict(String),
    /// An artifact or body digest did not match — exit 5.
    HashMismatch(String),
}

impl RuiError {
    /// A usage error (exit 2).
    pub fn usage(message: impl Into<String>) -> Self {
        Self::Usage(message.into())
    }

    /// A schema validation error (exit 2).
    pub fn schema(message: impl Into<String>) -> Self {
        Self::Schema(message.into())
    }

    /// A source availability error (exit 3).
    pub fn source_unavailable(message: impl Into<String>) -> Self {
        Self::SourceUnavailable(message.into())
    }

    /// A source timeout error (exit 3).
    pub fn source_timeout(message: impl Into<String>) -> Self {
        Self::SourceTimeout(message.into())
    }

    /// A store failure (exit 4).
    pub fn store(message: impl Into<String>) -> Self {
        Self::Store(message.into())
    }

    /// A store busy error (exit 4).
    pub fn busy(message: impl Into<String>) -> Self {
        Self::Busy(message.into())
    }

    /// A conflict error (exit 5).
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    /// A hash mismatch error (exit 5).
    pub fn hash_mismatch(message: impl Into<String>) -> Self {
        Self::HashMismatch(message.into())
    }

    /// The exit class this error maps to.
    pub fn exit_class(&self) -> ExitClass {
        match self {
            Self::Usage(_) | Self::Schema(_) => ExitClass::Usage,
            Self::SourceUnavailable(_) | Self::SourceTimeout(_) => ExitClass::Source,
            Self::Store(_) | Self::Busy(_) => ExitClass::Store,
            Self::Conflict(_) | Self::HashMismatch(_) => ExitClass::Conflict,
        }
    }

    /// The process exit code for this error.
    pub fn exit_code(&self) -> u8 {
        self.exit_class().code()
    }

    /// The human-readable diagnostic message.
    pub fn message(&self) -> &str {
        match self {
            Self::Usage(m)
            | Self::Schema(m)
            | Self::SourceUnavailable(m)
            | Self::SourceTimeout(m)
            | Self::Store(m)
            | Self::Busy(m)
            | Self::Conflict(m)
            | Self::HashMismatch(m) => m,
        }
    }
}

impl fmt::Display for RuiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

/// The result of running a command: either one JSON answer on stdout or
/// diagnostics on stderr under a mapped exit code.
#[derive(Debug)]
pub enum Outcome {
    /// A completed answer — exit 0, one JSON document on stdout.
    Answer(OutputEnvelope),
    /// A failure — mapped exit code, diagnostics on stderr, empty stdout.
    Error(RuiError),
}

impl Outcome {
    /// The process exit code for this outcome.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Answer(_) => ExitClass::Success.code(),
            Self::Error(err) => err.exit_code(),
        }
    }

    /// Write this outcome's stdout payload. An answer emits exactly one JSON
    /// document; an error emits nothing.
    pub fn write_stdout(&self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Answer(envelope) => {
                serde_json::to_writer(&mut *out, envelope)?;
                out.write_all(b"\n")
            }
            Self::Error(_) => Ok(()),
        }
    }

    /// Write this outcome's stderr diagnostics. An error emits
    /// `error: <message>`; an answer emits nothing. This covers diagnostics
    /// from answering commands; CLI argument-parse errors are drawn by
    /// `cli::run` itself with usage hints instead.
    pub fn write_stderr(&self, err: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Answer(_) => Ok(()),
            Self::Error(e) => writeln!(err, "error: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_version_serializes_as_contract_tag() {
        assert_eq!(SCHEMA_VERSION, "rui-output/1");
        assert_eq!(
            serde_json::to_value(SchemaVersion).unwrap(),
            serde_json::json!("rui-output/1")
        );
    }

    #[test]
    fn latency_from_duration_saturates() {
        assert_eq!(Latency::from(Duration::from_millis(7)).as_millis(), 7);
        let huge = Duration::new(u64::MAX, 999_999_999);
        assert_eq!(Latency::from(huge).as_millis(), u64::MAX);
    }
}

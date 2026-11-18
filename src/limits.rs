//! Typed, positively-validated sync limits (s0 spec, plan section 7).
//!
//! Two kinds of bound exist. *rui-configured limits* live in the optional
//! `[limits]` table of `config.toml`; every value must be a positive
//! integer and an absent table or key falls back to the section-7
//! defaults. *Contractual bounds* are fixed by the wire protocol and are
//! exposed as constants — they are not configurable because raising them
//! would accept what the source contract forbids.

use crate::output::RuiError;
use std::path::Path;
use std::time::Duration;

/// Maximum bytes in one export page (proposal: 4 MiB producer-side cap).
pub const PAGE_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum bytes in one artifact (proposal: 8 MiB contractual cap).
pub const ARTIFACT_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum records a page request may ask for (proposal: hard max 500).
pub const RECORDS_PER_PAGE_HARD_MAX: u64 = 500;
/// Minimum snapshot TTL the producer must honor (proposal).
pub const SNAPSHOT_TTL_MIN_SECS: u64 = 10 * 60;

/// rui-configured sync limits. Defaults come from plan section 7.
///
/// Invariants — every value positive and `records_per_page` at most
/// [`RECORDS_PER_PAGE_HARD_MAX`] — are enforced at construction only
/// (`Default` / [`Limits::from_config`]). Downstream code consumes the
/// values without re-validating; do not hand-build a `Limits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Entity + link revisions requested per export page. At most
    /// [`RECORDS_PER_PAGE_HARD_MAX`].
    pub records_per_page: u64,
    /// Maximum records (entity + link revisions) accepted in one export.
    pub records_per_export: u64,
    /// Maximum JSON bytes accepted in one export.
    pub export_json_bytes: u64,
    /// Maximum artifact bytes fetched in one sync.
    pub artifact_bytes_per_sync: u64,
    /// Deadline for a single source call.
    pub source_call_timeout: Duration,
    /// Deadline for one whole sync invocation.
    pub sync_deadline: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            records_per_page: 100,
            records_per_export: 20_000,
            export_json_bytes: 64 * 1024 * 1024,
            artifact_bytes_per_sync: 128 * 1024 * 1024,
            source_call_timeout: Duration::from_secs(30),
            sync_deadline: Duration::from_secs(180),
        }
    }
}

impl Limits {
    /// Parse the optional `[limits]` table of `config.toml`, applying
    /// defaults for absent keys. Every value must be a positive integer;
    /// `records_per_page` may not exceed the contractual hard max. Any
    /// invalid value fails here, before any sync work — the error names
    /// the config path and key so the malformed file can be fixed.
    pub fn from_config(table: Option<&toml::Value>, config_path: &Path) -> Result<Self, RuiError> {
        let mut limits = Self::default();
        let Some(table) = table else {
            return Ok(limits);
        };
        let table = table.as_table().ok_or_else(|| {
            RuiError::store(format!(
                "invalid [limits] value in {}: `limits` must be a TOML table",
                config_path.display()
            ))
        })?;
        if let Some(v) = table.get("records_per_page") {
            limits.records_per_page = positive(config_path, "records_per_page", v)?;
            if limits.records_per_page > RECORDS_PER_PAGE_HARD_MAX {
                return Err(invalid(
                    config_path,
                    "records_per_page",
                    &format!("exceeds the contractual maximum {RECORDS_PER_PAGE_HARD_MAX}"),
                ));
            }
        }
        if let Some(v) = table.get("records_per_export") {
            limits.records_per_export = positive(config_path, "records_per_export", v)?;
        }
        if let Some(v) = table.get("export_json_bytes") {
            limits.export_json_bytes = positive(config_path, "export_json_bytes", v)?;
        }
        if let Some(v) = table.get("artifact_bytes_per_sync") {
            limits.artifact_bytes_per_sync = positive(config_path, "artifact_bytes_per_sync", v)?;
        }
        if let Some(v) = table.get("source_call_timeout_secs") {
            limits.source_call_timeout =
                Duration::from_secs(positive(config_path, "source_call_timeout_secs", v)?);
        }
        if let Some(v) = table.get("sync_deadline_secs") {
            limits.sync_deadline =
                Duration::from_secs(positive(config_path, "sync_deadline_secs", v)?);
        }
        Ok(limits)
    }
}

fn positive(config_path: &Path, key: &str, value: &toml::Value) -> Result<u64, RuiError> {
    match value.as_integer() {
        Some(n) if n > 0 => Ok(n as u64),
        _ => Err(invalid(config_path, key, "must be a positive integer")),
    }
}

fn invalid(config_path: &Path, key: &str, reason: &str) -> RuiError {
    RuiError::store(format!(
        "invalid [limits] value in {}: limits.{key} {reason}",
        config_path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn path() -> PathBuf {
        PathBuf::from("/home/config.toml")
    }

    fn table(text: &str) -> toml::Value {
        let doc: toml::Table = toml::from_str(text).unwrap();
        doc.get("limits").cloned().unwrap()
    }

    #[test]
    fn absent_table_gives_defaults() {
        let limits = Limits::from_config(None, &path()).unwrap();
        assert_eq!(limits, Limits::default());
        assert_eq!(limits.records_per_page, 100);
        assert_eq!(limits.records_per_export, 20_000);
        assert_eq!(limits.export_json_bytes, 64 * 1024 * 1024);
        assert_eq!(limits.artifact_bytes_per_sync, 128 * 1024 * 1024);
        assert_eq!(limits.source_call_timeout, Duration::from_secs(30));
        assert_eq!(limits.sync_deadline, Duration::from_secs(180));
    }

    #[test]
    fn empty_table_gives_defaults() {
        let limits = Limits::from_config(Some(&table("[limits]\n")), &path()).unwrap();
        assert_eq!(limits, Limits::default());
    }

    #[test]
    fn each_key_accepts_a_positive_value() {
        let limits = Limits::from_config(
            Some(&table(
                "[limits]\nrecords_per_page = 50\nrecords_per_export = 500\n\
                 export_json_bytes = 1024\nartifact_bytes_per_sync = 2048\n\
                 source_call_timeout_secs = 5\nsync_deadline_secs = 60\n",
            )),
            &path(),
        )
        .unwrap();
        assert_eq!(limits.records_per_page, 50);
        assert_eq!(limits.records_per_export, 500);
        assert_eq!(limits.export_json_bytes, 1024);
        assert_eq!(limits.artifact_bytes_per_sync, 2048);
        assert_eq!(limits.source_call_timeout, Duration::from_secs(5));
        assert_eq!(limits.sync_deadline, Duration::from_secs(60));
    }

    #[test]
    fn zero_is_rejected() {
        let err = Limits::from_config(Some(&table("[limits]\nrecords_per_export = 0\n")), &path())
            .unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("records_per_export"));
    }

    #[test]
    fn negative_is_rejected() {
        let err = Limits::from_config(Some(&table("[limits]\nsync_deadline_secs = -3\n")), &path())
            .unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("sync_deadline_secs"));
    }

    #[test]
    fn wrong_type_is_rejected() {
        for text in [
            "[limits]\nrecords_per_page = \"many\"\n",
            "[limits]\nexport_json_bytes = 1.5\n",
            "[limits]\nsource_call_timeout_secs = true\n",
        ] {
            let err = Limits::from_config(Some(&table(text)), &path()).unwrap_err();
            assert_eq!(err.exit_code(), 4, "{text}");
        }
    }

    #[test]
    fn non_table_limits_is_rejected() {
        let doc: toml::Table = toml::from_str("limits = 42\n").unwrap();
        let err = Limits::from_config(doc.get("limits"), &path()).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("TOML table"));
    }

    #[test]
    fn records_per_page_at_hard_max_is_accepted() {
        let limits =
            Limits::from_config(Some(&table("[limits]\nrecords_per_page = 500\n")), &path())
                .unwrap();
        assert_eq!(limits.records_per_page, 500);
    }

    #[test]
    fn records_per_page_above_hard_max_is_rejected() {
        let err = Limits::from_config(Some(&table("[limits]\nrecords_per_page = 501\n")), &path())
            .unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("500"));
    }

    #[test]
    fn unknown_keys_are_tolerated() {
        let limits = Limits::from_config(
            Some(&table("[limits]\nrecords_per_page = 25\nfuture_key = 1\n")),
            &path(),
        )
        .unwrap();
        assert_eq!(limits.records_per_page, 25);
    }
}

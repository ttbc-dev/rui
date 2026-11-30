//! Home configuration (`config.toml`) persistence.
//!
//! Layout: a `schema_version` plus an optional single `[source]` table —
//! the initial version registers exactly one source (project plan §3).
//! The whole parsed document is retained so unknown keys written by
//! operators or future versions survive a load/store round-trip.

use crate::limits::Limits;
use crate::output::RuiError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::Path;

/// Config schema tag written by `rui init`.
pub const SCHEMA_VERSION: &str = "rui-config/1";

/// The single registered evidence source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceConfig {
    /// Source kind; only `taisan` exists in the initial version.
    pub kind: String,
    /// Caller-chosen source identifier (`--id`).
    pub id: String,
    /// Executable used to reach the source (`--bin`), resolved at call time.
    pub bin: String,
    /// Path of the taisan config file (`--config`).
    pub config: String,
    /// Declared producer store path (`--db`), passed to the source on
    /// every call. Optional for load compatibility: registrations made
    /// before this field existed parse as `None` and `sync` refuses
    /// them explicitly rather than falling back to a cwd-resolved
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db: Option<String>,
}

/// Contents of `config.toml`. `doc` retains the full parsed document so
/// keys rui does not know are written back verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub schema_version: String,
    /// The registered source, if any. At most one exists.
    pub source: Option<SourceConfig>,
    /// Validated sync limits — section-7 defaults unless `[limits]`
    /// overrides them. Read-only view of `doc`: `store()` serializes
    /// `doc`, so writing limits back (no command does yet) must update
    /// the table, not this field.
    pub limits: Limits,
    doc: toml::Table,
}

impl Config {
    /// A fresh config document as written by `rui init`.
    pub fn initial() -> Self {
        Self {
            schema_version: SCHEMA_VERSION.to_string(),
            source: None,
            limits: Limits::default(),
            doc: toml::Table::from_iter([(
                "schema_version".to_string(),
                toml::Value::String(SCHEMA_VERSION.to_string()),
            )]),
        }
    }

    /// Load an existing `config.toml`. A missing file means the home is not
    /// initialized; malformed content means the local store is corrupt.
    /// Both are store errors that record the resolved path.
    pub fn load(path: &Path) -> Result<Self, RuiError> {
        let text = fs::read_to_string(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                let home = path.parent().unwrap_or(path);
                RuiError::store(format!(
                    "rui home is not initialized at {} — run `rui init` first",
                    home.display()
                ))
            } else {
                RuiError::store(format!("failed to read {}: {e}", path.display()))
            }
        })?;
        let doc: toml::Table = toml::from_str(&text).map_err(|e| {
            RuiError::store(format!("config file {} is malformed: {e}", path.display()))
        })?;
        let schema_version = doc
            .get("schema_version")
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_string();
        if schema_version != SCHEMA_VERSION {
            return Err(RuiError::store(format!(
                "config file {} has unsupported schema_version {:?} (expected {:?})",
                path.display(),
                schema_version,
                SCHEMA_VERSION
            )));
        }
        let source = match doc.get("source") {
            None => None,
            Some(value) => Some(value.clone().try_into().map_err(|e| {
                RuiError::store(format!(
                    "config file {} has a malformed [source] table: {e}",
                    path.display()
                ))
            })?),
        };
        // Limits validate at load so a bad value fails before any sync work.
        let limits = Limits::from_config(doc.get("limits"), path)?;
        Ok(Self {
            schema_version,
            source,
            limits,
            doc,
        })
    }

    /// Register the single allowed source. A second registration is a
    /// usage error per the issue's acceptance criteria, before any write.
    pub fn register_source(&mut self, source: SourceConfig) -> Result<(), RuiError> {
        if let Some(existing) = &self.source {
            return Err(RuiError::usage(format!(
                "a source is already registered (id: {:?}); the initial version supports exactly one",
                existing.id
            )));
        }
        let value = toml::Value::try_from(&source).map_err(|e| {
            RuiError::store(format!("failed to encode source for config.toml: {e}"))
        })?;
        self.doc.insert("source".to_string(), value);
        self.source = Some(source);
        Ok(())
    }

    /// Persist the config atomically: write a uniquely named temp file in
    /// the same directory, fsync it, rename over `path`, then fsync the
    /// parent directory (best-effort). The temp file is removed on failure.
    pub fn store(&self, path: &Path) -> Result<(), RuiError> {
        let text = toml::to_string(&self.doc).map_err(|e| {
            RuiError::store(format!(
                "failed to serialize config for {}: {e}",
                path.display()
            ))
        })?;
        // create_new (O_EXCL) so a pre-planted symlink or leftover file at
        // the candidate name can never redirect or truncate our write.
        let mut attempt = 0u32;
        let (tmp, mut file) = loop {
            let candidate = path.with_extension(format!("tmp.{}.{}", std::process::id(), attempt));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => break (candidate, file),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 32 => {
                    attempt += 1;
                }
                Err(e) => {
                    return Err(RuiError::store(format!(
                        "failed to write {}: {e}",
                        candidate.display()
                    )));
                }
            }
        };
        let result = (|| -> Result<(), RuiError> {
            file.write_all(text.as_bytes())
                .map_err(|e| RuiError::store(format!("failed to write {}: {e}", tmp.display())))?;
            file.sync_all()
                .map_err(|e| RuiError::store(format!("failed to fsync {}: {e}", tmp.display())))?;
            drop(file);
            fs::rename(&tmp, path).map_err(|e| {
                RuiError::store(format!(
                    "failed to rename {} to {}: {e}",
                    tmp.display(),
                    path.display()
                ))
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        if let Some(parent) = path.parent()
            && let Ok(dir) = fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_preserves_source_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "schema_version = \"rui-config/1\"\noperator_note = \"keep me\"\n",
        )
        .unwrap();

        let mut config = Config::load(&path).unwrap();
        config
            .register_source(SourceConfig {
                kind: "taisan".into(),
                id: "local".into(),
                bin: "taisan".into(),
                config: "/abs/taisan.toml".into(),
                db: Some("/abs/workloop.db".into()),
            })
            .unwrap();
        config.store(&path).unwrap();

        let reloaded = Config::load(&path).unwrap();
        assert_eq!(reloaded.source.as_ref().unwrap().id, "local");
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("operator_note = \"keep me\""),
            "unknown key survived a load/store round-trip:\n{text}"
        );
    }

    #[test]
    fn unknown_keys_inside_source_table_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "schema_version = \"rui-config/1\"\n\n[source]\nkind = \"taisan\"\nid = \"a\"\nbin = \"b\"\nconfig = \"/c\"\nfuture_field = 42\n",
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.source.as_ref().unwrap().id, "a");
        config.store(&path).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("future_field = 42")
        );
    }

    #[test]
    fn missing_config_is_an_uninitialized_store_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let err = Config::load(&path).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains(dir.path().to_str().unwrap()));
    }

    #[test]
    fn malformed_config_is_a_store_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "not = [valid").unwrap();
        let err = Config::load(&path).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("malformed"));
    }

    #[test]
    fn wrong_schema_version_is_a_store_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "schema_version = \"other/9\"\n").unwrap();
        let err = Config::load(&path).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("unsupported schema_version"));
    }

    #[test]
    fn limits_table_is_validated_at_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "schema_version = \"rui-config/1\"\n\n[limits]\nrecords_per_page = 0\n",
        )
        .unwrap();
        let err = Config::load(&path).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("records_per_page"));
    }

    #[test]
    fn limits_defaults_apply_when_table_absent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "schema_version = \"rui-config/1\"\n").unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.limits, Limits::default());
    }

    #[test]
    fn limits_round_trip_preserves_explicit_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "schema_version = \"rui-config/1\"\n\n[limits]\nrecords_per_page = 250\nsync_deadline_secs = 90\n",
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.limits.records_per_page, 250);
        assert_eq!(
            config.limits.sync_deadline,
            std::time::Duration::from_secs(90)
        );
        config.store(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("records_per_page = 250"), "{text}");
    }

    #[test]
    fn legacy_source_without_db_loads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "schema_version = \"rui-config/1\"\n\n[source]\nkind = \"taisan\"\nid = \"a\"\nbin = \"b\"\nconfig = \"/c\"\n",
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.source.as_ref().unwrap().db, None);
    }

    #[test]
    fn second_source_is_a_usage_error() {
        let mut config = Config::initial();
        let source = SourceConfig {
            kind: "taisan".into(),
            id: "a".into(),
            bin: "b".into(),
            config: "/c".into(),
            db: Some("/d".into()),
        };
        config.register_source(source.clone()).unwrap();
        let err = config.register_source(source).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.message().contains("already registered"));
    }
}

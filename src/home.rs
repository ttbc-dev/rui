//! rui home directory resolution and initialization.
//!
//! Resolution order (project plan section 3): an explicit `--home` flag,
//! then the `RUI_HOME` environment variable, then `rui/` under the XDG data
//! directory.

use crate::output::RuiError;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// Directories created by `rui init` (project plan section 7 layout,
/// including `receipts/` from the s0 spec). The same set is required by
/// [`Home::validate`].
const LAYOUT_DIRS: &[&str] = &["graph", "objects/sha256", "receipts", "staging"];
const CONFIG_FILE: &str = "config.toml";
const LOCK_FILE: &str = "lock";

/// A resolved rui home directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home(PathBuf);

impl Home {
    /// Resolve the home directory: `flag` (`--home`) wins over `rui_home`
    /// (`RUI_HOME`), which wins over the XDG data directory. Resolution
    /// failures are usage errors describing what was tried.
    pub fn resolve(
        flag: Option<PathBuf>,
        rui_home: Option<OsString>,
        xdg_data_home: Option<OsString>,
        home_env: Option<OsString>,
    ) -> Result<Self, RuiError> {
        if let Some(path) = flag {
            return Ok(Self(path));
        }
        if let Some(path) = non_empty(rui_home) {
            return Ok(Self(path));
        }
        if let Some(data_dir) = xdg_data_dir(xdg_data_home, home_env) {
            return Ok(Self(data_dir.join("rui")));
        }
        Err(RuiError::usage(
            "could not determine rui home: pass --home, set RUI_HOME, or set XDG_DATA_HOME/HOME",
        ))
    }

    /// Resolve the home directory from the process environment.
    pub fn resolve_env(flag: Option<PathBuf>) -> Result<Self, RuiError> {
        Self::resolve(
            flag,
            std::env::var_os("RUI_HOME"),
            std::env::var_os("XDG_DATA_HOME"),
            std::env::var_os("HOME"),
        )
    }

    /// The resolved home path.
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Path of `config.toml` inside the home.
    pub fn config_path(&self) -> PathBuf {
        self.0.join(CONFIG_FILE)
    }

    /// Path of the `lock` file inside the home.
    pub fn lock_path(&self) -> PathBuf {
        self.0.join(LOCK_FILE)
    }

    /// Create the section-7 layout. Idempotent: existing files and
    /// directories are left untouched.
    pub fn init(&self) -> Result<(), RuiError> {
        fs::create_dir_all(&self.0).map_err(|e| store_err("create", &self.0, e))?;
        for dir in LAYOUT_DIRS {
            let path = self.0.join(dir);
            fs::create_dir_all(&path).map_err(|e| store_err("create", &path, e))?;
        }
        let config = self.config_path();
        if config.exists() {
            if !config.is_file() {
                return Err(RuiError::store(format!(
                    "{} exists but is not a regular file",
                    config.display()
                )));
            }
        } else {
            crate::config::Config::initial().store(&config)?;
        }
        let lock = self.lock_path();
        if !lock.exists() {
            // create_new (O_EXCL): a dangling symlink or racing entry must
            // never be written through — re-check as a regular file instead.
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock)
            {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(store_err("create", &lock, e)),
            }
        }
        if !lock.is_file() {
            return Err(RuiError::store(format!(
                "{} exists but is not a regular file",
                lock.display()
            )));
        }
        Ok(())
    }

    /// Validate an existing, well-formed home. Validation only — nothing
    /// on the filesystem is created or modified. Symlinks are followed:
    /// a linked `config.toml` or `lock` is acceptable because the lock
    /// fd locks the resolved target.
    ///
    /// A missing home (`init` was never run) and a malformed home
    /// (missing `config.toml`, a missing required subdirectory, or a
    /// `lock` entry that is not a regular file) are store errors (exit
    /// 4), matching the classification `Config::load` already applies to
    /// a missing config.
    pub fn validate(&self) -> Result<(), RuiError> {
        match self.0.try_exists() {
            Ok(true) => {}
            Ok(false) => {
                return Err(RuiError::store(format!(
                    "rui home is not initialized at {} — run `rui init` first",
                    self.0.display()
                )));
            }
            Err(e) => {
                return Err(RuiError::store(format!(
                    "failed to access rui home {}: {e}",
                    self.0.display()
                )));
            }
        }
        if !self.0.is_dir() {
            return Err(RuiError::store(format!(
                "rui home at {} is not a directory",
                self.0.display()
            )));
        }
        let malformed = |what: String| {
            RuiError::store(format!(
                "rui home at {} is malformed: {what} — re-run `rui init` to provision \
                 missing entries",
                self.0.display()
            ))
        };
        for entry in [CONFIG_FILE, LOCK_FILE] {
            let path = self.0.join(entry);
            match path.try_exists() {
                Ok(true) => {}
                Ok(false) => return Err(malformed(format!("missing `{entry}`"))),
                Err(e) => {
                    return Err(RuiError::store(format!(
                        "failed to access {}: {e}",
                        path.display()
                    )));
                }
            }
            if !path.is_file() {
                return Err(malformed(format!(
                    "`{entry}` exists but is not a regular file"
                )));
            }
        }
        for dir in LAYOUT_DIRS {
            let path = self.0.join(dir);
            match path.try_exists() {
                Ok(true) => {}
                Ok(false) => {
                    return Err(malformed(format!("missing required directory `{dir}`")));
                }
                Err(e) => {
                    return Err(RuiError::store(format!(
                        "failed to access {}: {e}",
                        path.display()
                    )));
                }
            }
            if !path.is_dir() {
                return Err(malformed(format!("`{dir}` exists but is not a directory")));
            }
        }
        Ok(())
    }
}

fn store_err(op: &str, path: &Path, e: std::io::Error) -> RuiError {
    RuiError::store(format!("failed to {op} {}: {e}", path.display()))
}

fn non_empty(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The XDG data directory: `$XDG_DATA_HOME` when set, non-empty and
/// absolute (relative values are invalid per the spec), else
/// `$HOME/.local/share`.
fn xdg_data_dir(xdg_data_home: Option<OsString>, home_env: Option<OsString>) -> Option<PathBuf> {
    if let Some(path) = non_empty(xdg_data_home).filter(|p| p.is_absolute()) {
        return Some(path);
    }
    non_empty(home_env).map(|home| home.join(".local").join("share"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    #[test]
    fn flag_wins_over_env() {
        let home = Home::resolve(
            Some(PathBuf::from("/flag")),
            Some(os("/env")),
            Some(os("/xdg")),
            Some(os("/home")),
        )
        .unwrap();
        assert_eq!(home.path(), Path::new("/flag"));
    }

    #[test]
    fn rui_home_wins_over_xdg() {
        let home =
            Home::resolve(None, Some(os("/env")), Some(os("/xdg")), Some(os("/home"))).unwrap();
        assert_eq!(home.path(), Path::new("/env"));
    }

    #[test]
    fn empty_rui_home_is_ignored() {
        let home = Home::resolve(None, Some(os("")), Some(os("/xdg")), None).unwrap();
        assert_eq!(home.path(), Path::new("/xdg/rui"));
    }

    #[test]
    fn xdg_data_home_is_used_with_rui_suffix() {
        let home = Home::resolve(None, None, Some(os("/xdg")), Some(os("/home"))).unwrap();
        assert_eq!(home.path(), Path::new("/xdg/rui"));
    }

    #[test]
    fn relative_xdg_data_home_falls_back_to_home() {
        let home = Home::resolve(None, None, Some(os("relative")), Some(os("/home"))).unwrap();
        assert_eq!(home.path(), Path::new("/home/.local/share/rui"));
    }

    #[test]
    fn home_env_provides_xdg_default() {
        let home = Home::resolve(None, None, None, Some(os("/home"))).unwrap();
        assert_eq!(home.path(), Path::new("/home/.local/share/rui"));
    }

    #[test]
    fn unresolvable_home_is_a_usage_error() {
        let err = Home::resolve(None, None, None, None).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.message().contains("could not determine rui home"));
    }

    fn initialized_home() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home(dir.path().join("rui-home"));
        home.init().unwrap();
        (dir, home)
    }

    #[test]
    fn init_creates_receipts_and_passes_validate() {
        let (_dir, home) = initialized_home();
        assert!(home.path().join("receipts").is_dir());
        home.validate().unwrap();
    }

    #[test]
    fn validate_missing_home_is_a_store_error() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home(dir.path().join("no-such-home"));
        let err = home.validate().unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("not initialized"));
    }

    #[test]
    fn validate_home_that_is_a_file_is_a_store_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rui-home");
        fs::write(&path, "not a directory").unwrap();
        let err = Home(path).validate().unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("not a directory"));
    }

    #[test]
    fn validate_missing_config_is_malformed() {
        let (_dir, home) = initialized_home();
        fs::remove_file(home.config_path()).unwrap();
        let err = home.validate().unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("malformed"));
        assert!(err.message().contains("config.toml"));
    }

    #[test]
    fn validate_missing_subdir_is_malformed() {
        for missing in ["graph", "objects/sha256", "receipts", "staging"] {
            let (_dir, home) = initialized_home();
            fs::remove_dir_all(home.path().join(missing)).unwrap();
            let err = home.validate().unwrap_err();
            assert_eq!(err.exit_code(), 4, "{missing}");
            assert!(err.message().contains(missing), "{missing}: {err:?}");
        }
    }

    #[test]
    fn validate_file_in_place_of_subdir_is_malformed() {
        let (_dir, home) = initialized_home();
        fs::remove_dir_all(home.path().join("staging")).unwrap();
        fs::write(home.path().join("staging"), "not a dir").unwrap();
        let err = home.validate().unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("not a directory"), "{err:?}");
    }

    #[test]
    fn validate_missing_lock_is_malformed() {
        let (_dir, home) = initialized_home();
        fs::remove_file(home.lock_path()).unwrap();
        let err = home.validate().unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("lock"));
    }

    #[test]
    fn validate_directory_in_place_of_lock_is_malformed() {
        let (_dir, home) = initialized_home();
        fs::remove_file(home.lock_path()).unwrap();
        fs::create_dir(home.lock_path()).unwrap();
        let err = home.validate().unwrap_err();
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn validate_malformed_home_leaves_filesystem_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let home_path = dir.path().join("partial");
        fs::create_dir(&home_path).unwrap();
        let home = Home(home_path.clone());
        assert!(home.validate().is_err());
        // Nothing was created: the directory still contains no entries.
        assert_eq!(fs::read_dir(&home_path).unwrap().count(), 0);
    }
}

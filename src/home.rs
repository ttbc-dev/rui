//! rui home directory resolution and initialization.
//!
//! Resolution order (project plan section 3): an explicit `--home` flag,
//! then the `RUI_HOME` environment variable, then `rui/` under the XDG data
//! directory.

use crate::output::RuiError;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// Directories created by `rui init` (project plan section 7 layout).
const LAYOUT_DIRS: &[&str] = &["graph", "objects/sha256", "staging"];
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
}

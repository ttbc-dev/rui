//! Advisory lock on the home `lock` file (s0 spec).
//!
//! `sync` takes an [`LockMode::Exclusive`] lock; read commands take
//! [`LockMode::Shared`]. Acquisition is fail-fast: a conflicting held
//! lock is a busy error (exit 4), never a wait. The lock is advisory at
//! the OS level (flock on Unix, `LockFileEx` on Windows) and is released
//! automatically when the guard drops — including process death, so a
//! crashed sync never wedges the home.

use crate::output::RuiError;
use fd_lock::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// How the caller wants the home locked. A shared lock is compatible
/// with other shared locks but conflicts with an exclusive one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    /// Read commands (`recall`, `history`, `explain`, `status`).
    Shared,
    /// The single writer command (`sync`).
    Exclusive,
}

/// An open handle on the home `lock` file. The file itself is a marker;
/// nothing is ever written to it.
pub struct HomeLock {
    lock: RwLock<fs::File>,
}

impl std::fmt::Debug for HomeLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HomeLock")
    }
}

/// A held lock. Exactly one of the two guards is `Some`; dropping it
/// releases the OS-level lock.
pub struct HomeLockGuard<'a> {
    _shared: Option<RwLockReadGuard<'a, fs::File>>,
    _exclusive: Option<RwLockWriteGuard<'a, fs::File>>,
}

impl std::fmt::Debug for HomeLockGuard<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self._exclusive.is_some() {
            "HomeLockGuard(Exclusive)"
        } else {
            "HomeLockGuard(Shared)"
        })
    }
}

impl HomeLock {
    /// Open the home `lock` file without acquiring it. A missing or
    /// unreadable file is a store error — `Home::validate` checks the
    /// home layout before this is used.
    pub fn open(path: &Path) -> Result<Self, RuiError> {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| {
                RuiError::store(format!("failed to open lock file {}: {e}", path.display()))
            })?;
        Ok(Self {
            lock: RwLock::new(file),
        })
    }

    /// Acquire without blocking. A conflicting held lock is a busy error
    /// (exit 4) — fd-lock maps contention to `ErrorKind::WouldBlock` on
    /// both the flock and `LockFileEx` paths; other I/O failures are
    /// store errors. Dropping the returned guard releases the lock on
    /// both normal and panic paths.
    pub fn acquire(&mut self, mode: LockMode) -> Result<HomeLockGuard<'_>, RuiError> {
        let result = match mode {
            LockMode::Shared => self.lock.try_read().map(|g| HomeLockGuard {
                _shared: Some(g),
                _exclusive: None,
            }),
            LockMode::Exclusive => self.lock.try_write().map(|g| HomeLockGuard {
                _shared: None,
                _exclusive: Some(g),
            }),
        };
        result.map_err(|e| {
            if e.kind() == ErrorKind::WouldBlock {
                RuiError::busy(
                    "the rui home is locked by another process (a sync is in progress or a \
                         read is holding the lock)"
                        .to_string(),
                )
            } else {
                RuiError::store(format!("failed to lock the rui home: {e}"))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        fs::File::create(&path).unwrap();
        (dir, path)
    }

    #[test]
    fn missing_lock_file_is_a_store_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = HomeLock::open(&dir.path().join("lock")).unwrap_err();
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn second_exclusive_acquire_is_busy() {
        let (_dir, path) = lock_file();
        let mut first = HomeLock::open(&path).unwrap();
        let _guard = first.acquire(LockMode::Exclusive).unwrap();

        let mut second = HomeLock::open(&path).unwrap();
        let err = second.acquire(LockMode::Exclusive).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.message().contains("locked"));
        // A refused acquire writes nothing — the marker stays empty.
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    }

    #[test]
    fn exclusive_acquire_during_shared_read_is_busy() {
        let (_dir, path) = lock_file();
        let mut reader = HomeLock::open(&path).unwrap();
        let _read = reader.acquire(LockMode::Shared).unwrap();

        let mut writer = HomeLock::open(&path).unwrap();
        let err = writer.acquire(LockMode::Exclusive).unwrap_err();
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn shared_read_during_exclusive_write_is_busy() {
        let (_dir, path) = lock_file();
        let mut writer = HomeLock::open(&path).unwrap();
        let _write = writer.acquire(LockMode::Exclusive).unwrap();

        let mut reader = HomeLock::open(&path).unwrap();
        let err = reader.acquire(LockMode::Shared).unwrap_err();
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn shared_reads_do_not_conflict() {
        let (_dir, path) = lock_file();
        let mut a = HomeLock::open(&path).unwrap();
        let _ga = a.acquire(LockMode::Shared).unwrap();
        let mut b = HomeLock::open(&path).unwrap();
        let _gb = b.acquire(LockMode::Shared).unwrap();
    }

    #[test]
    fn dropping_the_guard_releases_the_lock() {
        let (_dir, path) = lock_file();
        {
            let mut first = HomeLock::open(&path).unwrap();
            let _guard = first.acquire(LockMode::Exclusive).unwrap();
        }
        let mut second = HomeLock::open(&path).unwrap();
        let _guard = second.acquire(LockMode::Exclusive).unwrap();
    }

    #[test]
    fn panic_releases_the_lock() {
        let (_dir, path) = lock_file();
        let panic_path = path.clone();
        // Silence the default panic hook so the expected panic does not
        // litter the test log; restore it afterwards.
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let result = std::panic::catch_unwind(move || {
            let mut holder = HomeLock::open(&panic_path).unwrap();
            let _guard = holder.acquire(LockMode::Exclusive).unwrap();
            panic!("simulated crash mid-sync");
        });
        std::panic::set_hook(prev_hook);
        assert!(result.is_err());

        let mut second = HomeLock::open(&path).unwrap();
        let _guard = second.acquire(LockMode::Exclusive).unwrap();
    }

    #[test]
    fn independent_fd_contention_is_busy() {
        let (_dir, path) = lock_file();
        let mut first = HomeLock::open(&path).unwrap();
        let _guard = first.acquire(LockMode::Exclusive).unwrap();

        // A helper thread is still the same process, but a fresh fd —
        // flock-style locks are per open file description, so this
        // exercises the same conflict a second process would hit.
        let thread_path = path.clone();
        let code = std::thread::spawn(move || {
            let mut other = HomeLock::open(&thread_path).unwrap();
            match other.acquire(LockMode::Exclusive) {
                Ok(_guard) => 0,
                Err(err) => i32::from(err.exit_code()),
            }
        })
        .join()
        .unwrap();
        assert_eq!(code, 4);
    }
}

//! Per-sync staging under `staging/<sync-id>/` (s0 spec, P1–P6).
//!
//! Staging is disposable scratch: each fetched page lands verbatim in
//! `pages/NNNN.json` before batch validation runs, artifacts write to
//! `tmp/` before their digest-verified rename into `objects/`.
//!
//! The writer never deletes implicitly — `cleanup()` is the caller's
//! explicit choice. The sync engine removes staging on success and
//! preserves it on failure for diagnosis (issue #16 AC); the next
//! sync's P1 sweep reclaims either leftover like a crash orphan.

use crate::output::RuiError;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Opaque per-sync directory name `<utc-millis>-<pid>-<counter>`. Used
/// only for staging/receipts naming and diagnostics — never a resume
/// boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncId(String);

impl SyncId {
    /// Generate a name unique enough for per-sync directories: one
    /// process runs one sync at a time under the exclusive lock, so a
    /// millisecond timestamp plus pid plus counter suffices.
    pub fn generate() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        Self(format!(
            "{millis}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// The directory name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SyncId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// An open staging directory `staging/<sync-id>/` holding `pages/` and
/// `tmp/` scratch.
#[derive(Debug)]
pub struct StagingDir {
    dir: PathBuf,
}

impl StagingDir {
    /// Create `staging_root/<sync-id>/{pages,tmp}` fresh. A pre-existing
    /// directory for the same id is a store error — sync ids are meant
    /// to be unique.
    pub fn create(staging_root: &Path, sync_id: &SyncId) -> Result<Self, RuiError> {
        let dir = staging_root.join(sync_id.as_str());
        fs::create_dir(&dir).map_err(|e| store_err("create", &dir, e))?;
        for sub in ["pages", "tmp"] {
            fs::create_dir(dir.join(sub)).map_err(|e| {
                RuiError::store(format!(
                    "failed to create staging {}: {e}",
                    dir.join(sub).display()
                ))
            })?;
        }
        Ok(Self { dir })
    }

    /// The staging directory path.
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// `tmp/` — scratch for artifact bytes before digest verification.
    pub fn tmp_dir(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    /// Write one page's raw bytes verbatim as `pages/NNNN.json` (index
    /// zero-padded to four digits) and fsync it: the staged page must be
    /// durable before batch validation runs on it.
    pub fn write_page(&self, index: usize, raw: &[u8]) -> Result<PathBuf, RuiError> {
        let path = self.dir.join("pages").join(format!("{index:04}.json"));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| store_err("create", &path, e))?;
        file.write_all(raw)
            .and_then(|()| file.sync_all())
            .map_err(|e| store_err("write", &path, e))?;
        Ok(path)
    }

    /// Promote the completed page set to `receipts/<sync-id>/pages/` by
    /// rename — receipts become durable before the commit attempt, so a
    /// post-commit crash cannot lose them. The staging `pages/` dir is
    /// moved whole; `tmp/` stays behind for `cleanup`.
    pub fn promote_pages(&self, receipts_root: &Path) -> Result<PathBuf, RuiError> {
        let receipt_dir = receipts_root.join(
            self.dir
                .file_name()
                .expect("staging dir has a trailing component"),
        );
        fs::create_dir(&receipt_dir).map_err(|e| store_err("create", &receipt_dir, e))?;
        let target = receipt_dir.join("pages");
        fs::rename(self.dir.join("pages"), &target).map_err(|e| {
            // Remove the empty receipts/<id> we just created so a
            // failed promote leaves no half-made receipt dir behind.
            let _ = fs::remove_dir(&receipt_dir);
            store_err("rename staged pages to", &target, e)
        })?;
        for dir in [receipts_root, &receipt_dir] {
            if let Ok(d) = fs::File::open(dir) {
                let _ = d.sync_all();
            }
        }
        Ok(target)
    }

    /// Delete the whole staging directory. The caller decides when to
    /// call this — the sync engine cleans up on success and keeps the
    /// directory for diagnosis on failure (issue #16 AC).
    pub fn cleanup(self) -> Result<(), RuiError> {
        fs::remove_dir_all(&self.dir).map_err(|e| store_err("remove", &self.dir, e))
    }

    /// P1 orphan sweep: remove every entry under `staging/` except the
    /// current sync's directory — stale dirs and stray files alike.
    /// Runs under the exclusive lock, so "current" is the only live
    /// owner.
    pub fn sweep_orphans(staging_root: &Path, current: Option<&SyncId>) -> Result<(), RuiError> {
        let current_name = current.map(|id| std::ffi::OsStr::new(id.as_str()));
        let entries = match fs::read_dir(staging_root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(store_err("read", staging_root, e)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| store_err("read", staging_root, e))?;
            if current_name.is_some_and(|name| entry.file_name() == name) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                fs::remove_dir_all(&path).map_err(|e| store_err("remove orphan", &path, e))?;
            } else {
                fs::remove_file(&path).map_err(|e| store_err("remove orphan", &path, e))?;
            }
        }
        Ok(())
    }
}

fn store_err(op: &str, path: &Path, e: std::io::Error) -> RuiError {
    RuiError::store(format!("failed to {op} {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::ExitClass;

    fn staging_root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("staging");
        fs::create_dir(&root).unwrap();
        (dir, root)
    }

    #[test]
    fn create_makes_pages_and_tmp() {
        let (_dir, root) = staging_root();
        let id = SyncId::generate();
        let staging = StagingDir::create(&root, &id).unwrap();
        assert!(staging.path().join("pages").is_dir());
        assert!(staging.path().join("tmp").is_dir());
    }

    #[test]
    fn create_refuses_an_existing_dir() {
        let (_dir, root) = staging_root();
        let id = SyncId::generate();
        let _staging = StagingDir::create(&root, &id).unwrap();
        let err = StagingDir::create(&root, &id).unwrap_err();
        assert_eq!(err.exit_class(), ExitClass::Store);
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn write_page_failure_is_a_store_error() {
        // RM-14 at the exact write boundary: `pages/` gone or not a
        // directory after `create` fails the page write as a store
        // error, not an empty success.
        let (_dir, root) = staging_root();
        let staging = StagingDir::create(&root, &SyncId::generate()).unwrap();
        fs::remove_dir(staging.path().join("pages")).unwrap();
        fs::write(staging.path().join("pages"), b"not a directory").unwrap();
        let err = staging.write_page(0, b"page-zero").unwrap_err();
        assert_eq!(err.exit_class(), ExitClass::Store);
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn create_maps_a_non_directory_root_to_a_store_error() {
        // The staging phase's own mapping: a root that cannot hold a
        // child directory is a store fault (exit 4), and the message
        // names the directory create failed on.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("staging");
        fs::write(&root, b"not a directory").unwrap();
        let id = SyncId::generate();
        let err = StagingDir::create(&root, &id).unwrap_err();
        assert_eq!(err.exit_class(), crate::output::ExitClass::Store);
        assert_eq!(err.exit_code(), 4);
        let message = err.message();
        assert!(message.contains("failed to create"), "{message}");
        assert!(message.contains("staging"), "{message}");
        assert!(message.contains(id.as_str()), "{message}");
    }

    #[test]
    fn staged_pages_persist_verbatim_and_survive_crash() {
        let (_dir, root) = staging_root();
        let id = SyncId::generate();
        let staging = StagingDir::create(&root, &id).unwrap();
        let path = staging.write_page(0, b"page-zero").unwrap();
        staging.write_page(1, b"page-one").unwrap();
        assert_eq!(path.file_name().unwrap(), "0000.json");
        // Simulated crash: drop the handle without cleanup — staged
        // bytes stay on disk and read back verbatim.
        drop(staging);
        assert_eq!(
            fs::read(root.join(id.as_str()).join("pages/0000.json")).unwrap(),
            b"page-zero"
        );
        assert_eq!(
            fs::read(root.join(id.as_str()).join("pages/0001.json")).unwrap(),
            b"page-one"
        );
    }

    #[test]
    fn promote_moves_pages_into_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let staging_root = dir.path().join("staging");
        let receipts_root = dir.path().join("receipts");
        fs::create_dir(&staging_root).unwrap();
        fs::create_dir(&receipts_root).unwrap();
        let id = SyncId::generate();
        let staging = StagingDir::create(&staging_root, &id).unwrap();
        staging.write_page(0, b"raw-page").unwrap();

        let receipt_pages = staging.promote_pages(&receipts_root).unwrap();
        assert_eq!(
            fs::read(receipt_pages.join("0000.json")).unwrap(),
            b"raw-page"
        );
        assert!(!staging.path().join("pages").exists());
        assert!(staging.path().join("tmp").exists());
    }

    #[test]
    fn cleanup_removes_staging_dir() {
        let (_dir, root) = staging_root();
        let staging = StagingDir::create(&root, &SyncId::generate()).unwrap();
        staging.write_page(0, b"x").unwrap();
        let path = staging.path().to_path_buf();
        staging.cleanup().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn sweep_orphans_removes_dead_sync_dirs() {
        let (_dir, root) = staging_root();
        let dead1 = StagingDir::create(&root, &SyncId::generate()).unwrap();
        let dead2 = StagingDir::create(&root, &SyncId::generate()).unwrap();
        dead1.write_page(0, b"dead").unwrap();
        let dead1_path = dead1.path().to_path_buf();
        let dead2_path = dead2.path().to_path_buf();
        // Live sync keeps its own dir.
        let live_id = SyncId::generate();
        let _live = StagingDir::create(&root, &live_id).unwrap();
        drop(dead1);
        drop(dead2);

        StagingDir::sweep_orphans(&root, Some(&live_id)).unwrap();
        assert!(!dead1_path.exists());
        assert!(!dead2_path.exists());
        assert!(root.join(live_id.as_str()).exists());
    }

    #[test]
    fn sweep_orphans_without_current_removes_everything() {
        let (_dir, root) = staging_root();
        let dead = StagingDir::create(&root, &SyncId::generate()).unwrap();
        let dead_path = dead.path().to_path_buf();
        drop(dead);
        StagingDir::sweep_orphans(&root, None).unwrap();
        assert!(!dead_path.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn sweep_removes_stray_files() {
        let (_dir, root) = staging_root();
        let stray = root.join("stale-scratch");
        fs::write(&stray, b"x").unwrap();
        StagingDir::sweep_orphans(&root, None).unwrap();
        assert!(!stray.exists());
    }

    // APFS rejects non-UTF-8 names at the filesystem level, so this
    // regression only exists on filesystems that allow them (Linux CI).
    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn sweep_removes_non_utf8_dirs() {
        use std::os::unix::ffi::OsStrExt;
        let (_dir, root) = staging_root();
        let dir = root.join(std::ffi::OsStr::from_bytes(b"\xff\xfe"));
        fs::create_dir(&dir).unwrap();
        // A non-UTF-8 name must not be mistaken for the live sync's.
        let live_id = SyncId::generate();
        let _live = StagingDir::create(&root, &live_id).unwrap();
        StagingDir::sweep_orphans(&root, Some(&live_id)).unwrap();
        assert!(!dir.exists());
        assert!(root.join(live_id.as_str()).exists());
    }

    #[test]
    fn failed_promote_leaves_no_empty_receipt_dir() {
        let dir = tempfile::tempdir().unwrap();
        let staging_root = dir.path().join("staging");
        let receipts_root = dir.path().join("receipts");
        fs::create_dir(&staging_root).unwrap();
        fs::create_dir(&receipts_root).unwrap();
        let id = SyncId::generate();
        let staging = StagingDir::create(&staging_root, &id).unwrap();
        // Make the rename fail: remove the source pages dir first.
        fs::remove_dir(staging.path().join("pages")).unwrap();
        assert!(staging.promote_pages(&receipts_root).is_err());
        assert!(
            !receipts_root.join(id.as_str()).exists(),
            "no half-made receipt dir left behind"
        );
    }

    #[test]
    fn failure_path_preserves_staging_until_explicit_cleanup() {
        // A validation failure can keep every staged page for
        // diagnosis; deletion only happens on an explicit cleanup.
        let (_dir, root) = staging_root();
        let id = SyncId::generate();
        let staging = StagingDir::create(&root, &id).unwrap();
        staging.write_page(0, b"before-failure").unwrap();
        // Simulated validation failure: no cleanup — pages readable.
        let pages_dir = staging.path().join("pages");
        assert_eq!(
            fs::read(pages_dir.join("0000.json")).unwrap(),
            b"before-failure"
        );
        let dir_path = staging.path().to_path_buf();
        drop(staging);
        assert!(dir_path.exists());
        // ...and an explicit cleanup still removes it afterwards.
        let reopened = StagingDir {
            dir: dir_path.clone(),
        };
        reopened.cleanup().unwrap();
        assert!(!dir_path.exists());
    }
}

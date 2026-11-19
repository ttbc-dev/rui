//! Content-addressed artifact storage under `objects/sha256/<digest>`.
//!
//! P3 writes fetched bytes to a temp file in `staging/<sync-id>/tmp/`,
//! verifies length and SHA-256 against the page-advertised descriptor,
//! then atomically renames into `objects/sha256/`. A failed verification
//! removes the temp file and leaves no object entry — unreferenced
//! objects are never searched and need no GC in the initial version.

use crate::output::RuiError;
use crate::protocol::{ArtifactDescriptor, sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// `true` when `objects_root/<digest>` exists and its bytes verify —
/// the P3 check that decides whether a fetch is needed at all.
/// Content addressing makes the write idempotent: an object already
/// stored under its digest is never re-fetched. A present-but-corrupt
/// object is store corruption (conflict, exit 5), never silently
/// accepted.
pub fn object_verified(objects_root: &Path, digest: &str) -> Result<bool, RuiError> {
    let target = objects_root.join(digest);
    if !target.exists() {
        return Ok(false);
    }
    let existing = fs::read(&target).map_err(|e| store_err("read", &target, e))?;
    if sha256(&existing) != digest {
        return Err(RuiError::conflict(format!(
            "{} exists but does not match its digest name — object store corruption",
            target.display()
        )));
    }
    Ok(true)
}

/// Store `bytes` as the artifact named by `descriptor`.
///
/// Byte-count mismatches are producer contract violations (schema,
/// exit 2); digest mismatches are conflicts (exit 5). Both remove the
/// temp file and publish nothing. Re-storing an existing digest is a
/// no-op once the stored bytes are re-verified — an object that does
/// not match its digest name is store corruption (conflict, exit 5),
/// never reported as stored.
pub fn store_artifact(
    objects_root: &Path,
    tmp_dir: &Path,
    descriptor: &ArtifactDescriptor,
    bytes: &[u8],
) -> Result<PathBuf, RuiError> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = tmp_dir.join(format!(
        "artifact-{}-{}-{}.tmp",
        std::process::id(),
        nanos,
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let write_tmp = |bytes: &[u8]| -> Result<PathBuf, RuiError> {
        write_temp(&tmp, bytes, |file, bytes| file.write_all(bytes))?;
        Ok(tmp.clone())
    };

    let fail = |tmp: &Path, err: RuiError| -> Result<PathBuf, RuiError> {
        let _ = fs::remove_file(tmp);
        Err(err)
    };

    write_tmp(bytes)?;

    if bytes.len() as u64 != descriptor.byte_length {
        return fail(
            &tmp,
            RuiError::schema(format!(
                "artifact {} declares {} bytes but {} were fetched",
                descriptor.artifact_id,
                descriptor.byte_length,
                bytes.len()
            )),
        );
    }
    let digest = sha256(bytes);
    if digest != descriptor.sha256 {
        return fail(
            &tmp,
            RuiError::hash_mismatch(format!(
                "artifact {} digest mismatch: declared {} but fetched {}",
                descriptor.artifact_id, descriptor.sha256, digest
            )),
        );
    }

    let target = objects_root.join(&digest);
    match object_verified(objects_root, &digest) {
        Ok(true) => {
            let _ = fs::remove_file(&tmp);
            return Ok(target);
        }
        Ok(false) => {}
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    fs::rename(&tmp, &target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        store_err("rename artifact to", &target, e)
    })?;
    if let Ok(dir) = fs::File::open(objects_root) {
        let _ = dir.sync_all();
    }
    Ok(target)
}

/// Create `path`, run `writer`, then fsync it. The temp file this call
/// created is removed if writing or syncing fails; a create failure
/// deletes nothing because no file was created here.
fn write_temp(
    path: &Path,
    bytes: &[u8],
    writer: impl FnOnce(&mut fs::File, &[u8]) -> std::io::Result<()>,
) -> Result<(), RuiError> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| store_err("create", path, e))?;
    let result = writer(&mut file, bytes).and_then(|()| file.sync_all());
    drop(file);
    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(path);
            Err(store_err("write", path, e))
        }
    }
}

fn store_err(op: &str, path: &Path, e: std::io::Error) -> RuiError {
    RuiError::store(format!("failed to {op} {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ArtifactIdentity, Availability};

    fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let objects = dir.path().join("objects/sha256");
        let tmp = dir.path().join("staging/s1/tmp");
        fs::create_dir_all(&objects).unwrap();
        fs::create_dir_all(&tmp).unwrap();
        (dir, objects, tmp)
    }

    fn descriptor_for(bytes: &[u8]) -> ArtifactDescriptor {
        ArtifactDescriptor {
            artifact_id: "observations".to_string(),
            identity: ArtifactIdentity {
                installation_id: "i".to_string(),
                store_epoch: "e".to_string(),
                source_id: "s".to_string(),
                revision: "r1".to_string(),
                revision_seq: 1,
            },
            sha256: sha256(bytes),
            byte_length: bytes.len() as u64,
            media_type: "application/octet-stream".to_string(),
            availability: Availability::Available,
        }
    }

    #[test]
    fn valid_artifact_is_stored_by_digest() {
        let (_dir, objects, tmp) = dirs();
        let bytes = b"artifact-bytes";
        let descriptor = descriptor_for(bytes);
        let path = store_artifact(&objects, &tmp, &descriptor, bytes).unwrap();
        assert_eq!(path, objects.join(descriptor.sha256.clone()));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0, "tmp cleaned");
    }

    #[test]
    fn tampered_digest_leaves_no_object() {
        let (_dir, objects, tmp) = dirs();
        let mut descriptor = descriptor_for(b"real bytes");
        descriptor.sha256 = "0".repeat(64); // tampered declaration
        let err = store_artifact(&objects, &tmp, &descriptor, b"real bytes").unwrap_err();
        assert_eq!(err.exit_code(), 5, "digest mismatch is a conflict");
        assert_eq!(fs::read_dir(&objects).unwrap().count(), 0, "no object file");
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0, "no temp file");
    }

    #[test]
    fn wrong_byte_length_is_a_contract_violation() {
        let (_dir, objects, tmp) = dirs();
        let mut descriptor = descriptor_for(b"abc");
        descriptor.byte_length = 999;
        let err = store_artifact(&objects, &tmp, &descriptor, b"abc").unwrap_err();
        assert_eq!(err.exit_code(), 2, "length violation is schema class");
        assert_eq!(fs::read_dir(&objects).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
    }

    #[test]
    fn restoring_same_digest_is_a_no_op() {
        let (_dir, objects, tmp) = dirs();
        let bytes = b"same";
        let descriptor = descriptor_for(bytes);
        let first = store_artifact(&objects, &tmp, &descriptor, bytes).unwrap();
        let second = store_artifact(&objects, &tmp, &descriptor, bytes).unwrap();
        assert_eq!(first, second);
        assert_eq!(fs::read_dir(&objects).unwrap().count(), 1);
    }

    #[test]
    fn corrupt_existing_object_is_a_conflict_not_a_store() {
        let (_dir, objects, tmp) = dirs();
        let bytes = b"real";
        let descriptor = descriptor_for(bytes);
        // A damaged store entry under the right digest name.
        fs::write(objects.join(&descriptor.sha256), b"corrupted").unwrap();
        let err = store_artifact(&objects, &tmp, &descriptor, bytes).unwrap_err();
        assert_eq!(err.exit_code(), 5);
        // The corrupt entry is left for diagnosis, not overwritten.
        assert_eq!(
            fs::read(objects.join(&descriptor.sha256)).unwrap(),
            b"corrupted"
        );
    }

    #[test]
    fn leftover_tmp_does_not_block_a_store() {
        let (_dir, objects, tmp) = dirs();
        // A crash-orphaned temp file from an earlier attempt.
        fs::write(tmp.join("artifact-0-0-0.tmp"), b"stale").unwrap();
        let bytes = b"payload";
        let descriptor = descriptor_for(bytes);
        store_artifact(&objects, &tmp, &descriptor, bytes).unwrap();
        assert_eq!(fs::read(objects.join(&descriptor.sha256)).unwrap(), bytes);
    }

    #[test]
    fn write_failure_removes_the_temp_file_it_created() {
        let (_dir, _objects, tmp) = dirs();
        let path = tmp.join("artifact-injected.tmp");
        let err = write_temp(&path, b"payload", |file, _| {
            file.write_all(b"partial")?;
            Err(std::io::Error::other("injected write failure"))
        })
        .unwrap_err();
        assert_eq!(err.exit_code(), 4, "a write failure is a store fault");
        assert!(!path.exists(), "the temp file is removed");
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0, "tmp is empty");
    }

    #[test]
    fn create_failure_in_a_missing_tmp_dir_is_a_store_error() {
        let (_dir, _objects, tmp) = dirs();
        let missing = tmp.join("missing");
        let path = missing.join("artifact-injected.tmp");
        let err = write_temp(&path, b"payload", |file, bytes| file.write_all(bytes)).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(!path.exists(), "a create failure deletes nothing");
    }

    #[test]
    fn create_failure_does_not_delete_a_pre_existing_file() {
        let (_dir, _objects, tmp) = dirs();
        let path = tmp.join("artifact-orphan.tmp");
        fs::write(&path, b"orphan").unwrap();
        let err = write_temp(&path, b"payload", |file, bytes| file.write_all(bytes)).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert_eq!(
            fs::read(&path).unwrap(),
            b"orphan",
            "a file this call did not create is never removed"
        );
    }
}

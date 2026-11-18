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

/// Store `bytes` as the artifact named by `descriptor`.
///
/// Byte-count mismatches are producer contract violations (schema,
/// exit 2); digest mismatches are conflicts (exit 5). Both remove the
/// temp file and publish nothing. Re-storing an existing digest is a
/// no-op — the name is the digest, so an existing entry is by
/// definition the same content.
pub fn store_artifact(
    objects_root: &Path,
    tmp_dir: &Path,
    descriptor: &ArtifactDescriptor,
    bytes: &[u8],
) -> Result<PathBuf, RuiError> {
    let tmp = tmp_dir.join(format!(
        "artifact-{}-{}.tmp",
        std::process::id(),
        sha256(bytes).get(..12).unwrap_or_default()
    ));
    let write_tmp = |bytes: &[u8]| -> Result<PathBuf, RuiError> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| store_err("create", &tmp, e))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| store_err("write", &tmp, e))?;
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
    if target.exists() {
        // Same digest name ⇒ same content; the object is already stored.
        let _ = fs::remove_file(&tmp);
        return Ok(target);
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
}

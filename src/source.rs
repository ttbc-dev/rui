//! The `EvidenceSource` boundary (plan §9) and the fixture-backed
//! implementation.
//!
//! `sync` talks to exactly one source: `export_page` pulls the next page
//! of an export, `fetch_artifact` pulls one artifact's bytes. The trait
//! returns *raw response bytes alongside the validated page* because the
//! sync pipeline stores those bytes verbatim as receipts.
//!
//! Error classification is deliberately two-level: a well-formed error
//! envelope surfaces as [`SourceError::Protocol`] carrying the producer's
//! structured reason; a response that fails envelope decode or wire
//! validation surfaces as [`SourceError::Invalid`] carrying the typed
//! [`ValidationError`]; transport failure and timeouts surface separately.
//! The sync engine (s4) maps reason codes and wire errors to exit classes
//! per `docs/source-contract.md`.

use crate::output::RuiError;
use crate::protocol::{
    ArtifactRequest, ErrorCode, ExportPage, ExportRequest, ProtocolError, ValidationError,
    decode_and_validate_export, decode_artifact_envelope,
};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

/// One export page plus the raw response bytes receipts store verbatim.
#[derive(Debug)]
pub struct FetchedPage {
    /// The serialized response envelope — what P2 writes to
    /// `staging/<sync-id>/pages/` and later promotes to `receipts/`. A
    /// process adapter yields the transport bytes verbatim; the fixture
    /// replays a bare doc's input bytes verbatim and re-serializes the
    /// `envelope` member of a `{request, envelope}` doc (canonical JSON).
    pub raw: Vec<u8>,
    /// The decoded, wire-validated page.
    pub page: ExportPage,
    /// The envelope's `as_of` timestamp — the fetch time provenance
    /// records for this batch.
    pub as_of: Option<u64>,
}

/// A failure at the source boundary.
#[derive(Debug)]
pub enum SourceError {
    /// The source answered a well-formed error envelope; `reason` is the
    /// producer's structured code (`checkpoint_expired`, `digest_mismatch`,
    /// ...). Reason-code → exit-class mapping is the sync engine's job.
    Protocol(ProtocolError),
    /// Response bytes failed envelope decode or wire validation. The
    /// typed error survives to classification so the contract's exit
    /// class is applied instead of collapsing every rejection to schema.
    Invalid(ValidationError),
    /// The source could not be reached at all (spawn/IO failure).
    Unavailable(String),
    /// A local filesystem fault or precondition violation on rui's
    /// side — the adapter's scratch/capture handling, or the declared
    /// store path failing its pre-spawn check — never a source fault
    /// (exit 4, not 3).
    Local(String),
    /// Captured output exceeded the configured bound — a bound
    /// violation (class 2), reported before any parse attempt.
    Bound(String),
    /// The per-call deadline was exceeded.
    Timeout(String),
}

impl SourceError {
    /// Map to the process-level error taxonomy, applying the
    /// reason-code → exit-class table in `docs/source-contract.md`:
    /// source faults → 3, contract/bound violations → 2, identity and
    /// integrity conflicts → 5, local store/config → 4.
    ///
    /// `snapshot_expired` classifies as `source`: the transparent
    /// single-restart is the engine's decision, made on `reason.code`
    /// before it classifies the terminal failure.
    pub fn to_rui_error(&self) -> RuiError {
        match self {
            Self::Protocol(reason) => classify_reason(reason),
            Self::Invalid(error) => classify_validation(error),
            Self::Unavailable(msg) => RuiError::source_unavailable(msg.clone()),
            Self::Local(msg) => RuiError::store(msg.clone()),
            Self::Bound(msg) => RuiError::schema(msg.clone()),
            Self::Timeout(msg) => RuiError::source_timeout(msg.clone()),
        }
    }
}

/// Wire-validation error → `RuiError`, per the class-A table in
/// `docs/source-contract.md`. `pub(crate)` so the sync engine classifies
/// batch-level sequence validation the same way per-page validation is.
pub(crate) fn classify_validation(error: &ValidationError) -> RuiError {
    let detail = format!("source response failed wire validation: {error}");
    match error {
        // RM-6: record body digest vs body_json is an integrity conflict.
        ValidationError::BodyDigest => RuiError::hash_mismatch(detail),
        // RM-12: fetched artifact bytes fail SHA-256 verification.
        ValidationError::ArtifactDigest => RuiError::hash_mismatch(detail),
        // RM-7: same identity with two revisions or two digests is an
        // identity conflict.
        ValidationError::ArtifactIdentityMismatch | ValidationError::ConflictingRevision => {
            RuiError::conflict(detail)
        }
        // RM-11: an available descriptor the source could not serve.
        ValidationError::ArtifactUnavailable => RuiError::source_unavailable(detail),
        // RM-10: the 8 MiB artifact cap is contractual.
        ValidationError::ArtifactTooLarge => RuiError::schema(detail),
        // RM-10: fetched byte count vs declared byte_length is a bound.
        ValidationError::ArtifactLength => RuiError::schema(detail),
        // RM-5: malformed envelope, unknown major version, schema
        // violation, body identity mismatch, non-identical descriptors.
        ValidationError::UnsupportedProtocol
        | ValidationError::InvalidJson
        | ValidationError::InvalidRequest
        | ValidationError::InvalidField
        | ValidationError::PageSize
        | ValidationError::PageTokens
        | ValidationError::Watermark
        | ValidationError::Ordering
        | ValidationError::DuplicateRevision
        | ValidationError::BodyIdentity
        | ValidationError::RecordKindMismatch => RuiError::schema(detail),
        // RM-8: an undeclared dangling endpoint is a malformed export.
        ValidationError::UnresolvedEndpoint => RuiError::schema(detail),
    }
}

/// Reason-code → `RuiError`, per the class-A table in
/// `docs/source-contract.md`.
fn classify_reason(reason: &ProtocolError) -> RuiError {
    let detail = format!("source returned {}: {}", code_name(reason), reason.message);
    match reason.code {
        ErrorCode::InvalidCursor
        | ErrorCode::SnapshotExpired
        | ErrorCode::ArtifactUnavailable
        | ErrorCode::StoreUnavailable => RuiError::source_unavailable(detail),
        ErrorCode::UnsupportedProtocol
        | ErrorCode::InvalidRequest
        | ErrorCode::RecordTooLarge
        | ErrorCode::ArtifactTooLarge => RuiError::schema(detail),
        ErrorCode::CheckpointExpired
        | ErrorCode::InstallationMismatch
        | ErrorCode::EpochMismatch => RuiError::conflict(detail),
        ErrorCode::DigestMismatch => RuiError::hash_mismatch(detail),
        ErrorCode::Usage | ErrorCode::Forbidden => RuiError::usage(detail),
        ErrorCode::Config | ErrorCode::Store => RuiError::store(detail),
    }
}

fn code_name(reason: &ProtocolError) -> String {
    serde_json::to_value(reason.code)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{:?}", reason.code))
}

/// Read-only evidence source (plan §9). `&mut self` because real
/// adapters hold process state; the fixture replays a tape.
///
/// Both calls carry the configured per-call deadline
/// (`Limits::source_call_timeout`, RM-2). Enforcing it is the adapter's
/// responsibility — it owns the transport and must return
/// [`SourceError::Timeout`] when the budget elapses, which the sync
/// engine classifies as a source fault (exit 3). The engine checks the
/// separate 180 s sync deadline (RM-13, exit 2) between calls only and
/// never pre-empts a blocking adapter call.
pub trait EvidenceSource {
    /// Fetch the next export page for `request` (initial or cursor /
    /// checkpoint continuation) within `timeout`. Success yields raw +
    /// validated page; structured producer errors surface as
    /// `SourceError::Protocol`.
    fn export_page(
        &mut self,
        request: &ExportRequest,
        timeout: Duration,
    ) -> Result<FetchedPage, SourceError>;

    /// Fetch one artifact's bytes for `request` within `timeout`. The
    /// digest check is the caller's job (object store); this call returns
    /// the raw payload.
    fn fetch_artifact(
        &mut self,
        request: &ArtifactRequest,
        timeout: Duration,
    ) -> Result<Vec<u8>, SourceError>;
}

/// A source that replays `rui-evidence/1` fixture documents.
///
/// Export calls consume docs in push order; each doc is a
/// request-envelope (`{"request":…,"envelope":…}`) and the incoming
/// request must equal the recorded one — a mismatch or an exhausted
/// tape is a caller bug and panics. Artifact calls are keyed by
/// `artifact_id`; each entry pairs an envelope doc (either shape) with
/// its payload bytes.
#[derive(Default)]
pub struct FixtureSource {
    export_docs: VecDeque<ExportDoc>,
    artifacts: HashMap<String, ArtifactDoc>,
}

struct ExportDoc {
    /// The recorded request, when the doc has a `request` field. Bare
    /// error envelopes carry none and answer any request.
    request: Option<ExportRequest>,
    envelope: Vec<u8>,
}

struct ArtifactDoc {
    /// The recorded request, when the doc has a `request` field. Bare
    /// error envelopes carry none and answer any request.
    request: Option<ArtifactRequest>,
    envelope: Vec<u8>,
    payload: Vec<u8>,
}

impl FixtureSource {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one export doc in replay order. `doc` is the raw fixture
    /// document (`{"request":…,"envelope":…}` or a bare error envelope).
    pub fn push_export_doc(&mut self, doc: impl Into<Vec<u8>>) {
        let doc_bytes = doc.into();
        let doc: serde_json::Value =
            serde_json::from_slice(&doc_bytes).expect("export doc is not JSON");
        let (request, envelope) = split_doc(&doc_bytes, &doc);
        let request = request
            .map(|v| serde_json::from_value::<ExportRequest>(v).expect("doc request is malformed"));
        self.export_docs.push_back(ExportDoc { request, envelope });
    }

    /// Register one artifact: `envelope` is the fixture doc (either
    /// shape), `payload` the artifact bytes the source would send.
    /// Re-pushing an `artifact_id` is a fixture-authoring error.
    pub fn push_artifact(
        &mut self,
        artifact_id: impl Into<String>,
        envelope: impl Into<Vec<u8>>,
        payload: impl Into<Vec<u8>>,
    ) {
        let doc_bytes = envelope.into();
        let doc: serde_json::Value =
            serde_json::from_slice(&doc_bytes).expect("artifact doc is not JSON");
        let (request, envelope) = split_doc(&doc_bytes, &doc);
        let request = request.map(|v| {
            serde_json::from_value::<ArtifactRequest>(v).expect("doc request is malformed")
        });
        let artifact_id = artifact_id.into();
        assert!(
            !self.artifacts.contains_key(&artifact_id),
            "fixture artifact {artifact_id:?} pushed twice"
        );
        self.artifacts.insert(
            artifact_id,
            ArtifactDoc {
                request,
                envelope,
                payload: payload.into(),
            },
        );
    }
}

/// Split a fixture doc into its optional recorded request and the
/// response bytes to replay. Accept docs carry `{request, envelope}` —
/// the replayed bytes are the re-serialized `envelope` member. Error
/// docs are bare envelopes and replay byte-verbatim; a bare doc
/// carrying `request` is a fixture-authoring error because the request
/// would leak into the receipt.
fn split_doc(doc_bytes: &[u8], doc: &serde_json::Value) -> (Option<serde_json::Value>, Vec<u8>) {
    match doc.get("envelope") {
        Some(envelope) => (
            doc.get("request").cloned(),
            serde_json::to_vec(envelope).expect("envelope reserializes"),
        ),
        None => {
            assert!(
                doc.get("request").is_none(),
                "bare fixture doc must not carry a request field"
            );
            (None, doc_bytes.to_vec())
        }
    }
}

impl EvidenceSource for FixtureSource {
    fn export_page(
        &mut self,
        request: &ExportRequest,
        _timeout: Duration,
    ) -> Result<FetchedPage, SourceError> {
        let doc = self
            .export_docs
            .pop_front()
            .expect("fixture tape exhausted: no export doc left for this call");
        if let Some(recorded) = &doc.request {
            assert_eq!(
                recorded, request,
                "fixture replay: request differs from the recorded doc (cursor chaining broken?)"
            );
        }
        let envelope =
            decode_and_validate_export(&doc.envelope, request).map_err(SourceError::Invalid)?;
        let as_of = envelope.as_of;
        match envelope.status {
            crate::protocol::QueryStatus::Accepted => Ok(FetchedPage {
                raw: doc.envelope,
                page: envelope.result.expect("accepted envelope carries a page"),
                as_of,
            }),
            crate::protocol::QueryStatus::Error => Err(SourceError::Protocol(
                envelope.reason.expect("error envelope carries a reason"),
            )),
        }
    }

    fn fetch_artifact(
        &mut self,
        request: &ArtifactRequest,
        _timeout: Duration,
    ) -> Result<Vec<u8>, SourceError> {
        let doc = self
            .artifacts
            .get(&request.artifact_id)
            .unwrap_or_else(|| panic!("fixture has no artifact {:?}", request.artifact_id));
        if let Some(recorded) = &doc.request {
            assert_eq!(
                recorded, request,
                "fixture replay: artifact request differs from the recorded doc"
            );
        }
        let envelope = decode_artifact_envelope(&doc.envelope).map_err(SourceError::Invalid)?;
        match envelope.status {
            crate::protocol::QueryStatus::Error => Err(SourceError::Protocol(
                envelope.reason.expect("error envelope carries a reason"),
            )),
            crate::protocol::QueryStatus::Accepted => {
                let result = envelope.result.expect("accepted envelope carries a result");
                if result.descriptor.artifact_id != request.artifact_id {
                    return Err(SourceError::Invalid(
                        ValidationError::ArtifactIdentityMismatch,
                    ));
                }
                if result.descriptor.sha256 != request.sha256 {
                    return Err(SourceError::Invalid(ValidationError::ArtifactDigest));
                }
                Ok(doc.payload.clone())
            }
        }
    }
}

/// An `EvidenceSource` over the proposed taisan CLI (proposal §Operations):
///
/// ```sh
/// taisan --config CONFIG --db DB evidence export [--after A | --cursor C] --limit N
/// taisan --config CONFIG --db DB evidence artifact --id I --sha256 D --output P
/// ```
///
/// `DB` is the producer store path declared at `source add`; a declared
/// path missing or not a regular file at call time fails the call before
/// spawn, so store resolution never falls back to the child's working
/// directory. One spawned process per call, bounded by the call's `timeout`. stdout
/// and stderr are pipes drained by threads so a verbose producer can
/// never stall on a full buffer; the captured stdout keeps only the
/// first `max_stdout_bytes + 1` bytes and stderr only a bounded tail.
/// Artifact payloads are written by the producer to a per-call scratch
/// file that `fetch_artifact` watches against the artifact bound while
/// the child runs. The decoded envelope is authoritative whenever it
/// parses — a non-zero exit only decides classification when the
/// producer left nothing decodable.
pub struct ProcessSource {
    bin: std::ffi::OsString,
    config: std::ffi::OsString,
    /// The declared producer store path (`--db`), forwarded on every
    /// call so store resolution never depends on the child's working
    /// directory.
    db: std::ffi::OsString,
    /// Cap on captured stdout bytes, checked before any parse — the
    /// `export_json_bytes` bound applied per call.
    max_stdout_bytes: u64,
    /// Base counter for per-call scratch dir names; collisions are
    /// resolved by `CallDir::create` retrying with a bumped suffix.
    temp_counter: u64,
}

/// The captured output of one source call — raw bytes the caller may
/// store verbatim as receipts.
struct CallOutput {
    stdout: Vec<u8>,
    exit_ok: bool,
    /// Set when rui's own bound watch killed the child: the breached
    /// `(limit name, cap)` pair. The kill is rui's enforcement — the
    /// call classifies as the bound violation (2), not whatever the
    /// killed exit status would suggest.
    bound_breach: Option<(&'static str, u64)>,
}

/// A per-call scratch directory under the system temp dir, removed on
/// drop. `create_dir` is atomic-exclusive: a pre-existing path (planted
/// symlink or directory on a shared `/tmp`) fails and the caller retries
/// with a fresh suffix. The dir is created owner-only (0700) so captured
/// evidence bytes are not readable by other users of a shared machine,
/// and nothing planted inside it can be followed. The artifact
/// `--output` path lives inside — predictable names are harmless when
/// the parent is owned.
struct CallDir {
    path: std::path::PathBuf,
}

impl CallDir {
    fn create(counter: u64) -> Result<Self, SourceError> {
        // Nanos in the name keep dirs unique across PID reuse even when
        // a killed process left remnants behind.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        for attempt in 0..16_u64 {
            let path = std::env::temp_dir().join(format!(
                "rui-source-{}-{}-{}",
                std::process::id(),
                nanos,
                counter.wrapping_add(attempt)
            ));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(SourceError::Local(format!(
                        "create source call dir {}: {e}",
                        path.display()
                    )));
                }
            }
        }
        Err(SourceError::Local(
            "could not allocate a unique source call dir".to_string(),
        ))
    }
}

impl Drop for CallDir {
    fn drop(&mut self) {
        // Best-effort: a leftover dir is inert scratch space, never
        // part of the committed store.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// How `read_capped` failed: a real IO fault, or the bound tripped.
enum CappedRead {
    Io(std::io::Error),
    Over,
}

/// Bound on the stderr drain's retained buffer — the bytes are
/// discarded after collection, so this only caps transient memory.
const STDERR_CAP: usize = 64 * 1024;

/// Read at most `cap` bytes of `path`; one byte past the cap reports
/// [`CappedRead::Over`] instead of a truncated buffer, so callers
/// classify the bound violation rather than parse partial bytes.
fn read_capped(path: &std::path::Path, cap: u64) -> Result<Vec<u8>, CappedRead> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(CappedRead::Io)?;
    let mut buf = Vec::new();
    let n = file
        .take(cap.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(CappedRead::Io)?;
    if n as u64 > cap {
        Err(CappedRead::Over)
    } else {
        Ok(buf)
    }
}

/// A pipe-drain thread's shared buffer and handle.
type Drain = (
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    std::thread::JoinHandle<()>,
);

/// Collect a pipe-drain thread's buffer once the child has exited. The
/// thread ends at pipe EOF — normally instant; the wait is bounded so
/// a stray descendant holding the pipe cannot stall the answer.
fn collect_drain(drain: Option<Drain>) -> Vec<u8> {
    let Some((buf, handle)) = drain else {
        return Vec::new();
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    while !handle.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()))
}

impl ProcessSource {
    /// `bin`, `config` and `db` come from the registered
    /// [`SourceConfig`]; each call's deadline is the `timeout` the
    /// trait passes (`source_call_timeout`, RM-2) and
    /// `max_stdout_bytes` the `export_json_bytes` bound applied to
    /// each captured response before it is parsed.
    pub fn new(
        bin: impl Into<std::ffi::OsString>,
        config: impl Into<std::ffi::OsString>,
        db: impl Into<std::ffi::OsString>,
        max_stdout_bytes: u64,
    ) -> Self {
        Self {
            bin: bin.into(),
            config: config.into(),
            db: db.into(),
            max_stdout_bytes,
            temp_counter: 0,
        }
    }

    /// Spawn `args`, bound the run to `timeout`, and drain the
    /// captured output. A deadline breach kills the child and is
    /// reported as `Timeout`; spawn/IO trouble is `Unavailable`.
    ///
    /// stdout and stderr are pipes drained on side threads: stdout
    /// keeps the first `max_stdout_bytes + 1` bytes (one past the cap
    /// marks the call over-bound) and stderr is drained and discarded —
    /// producer-controlled text never enters diagnostics. Neither
    /// stream can stall the child on a full pipe nor grow
    /// without bound, and stream volume never kills the child — the
    /// over-bound classification waits for the child's own exit
    /// status, so the same producer behavior always maps to the same
    /// class. `watch` entries (the artifact `--output` file) are still
    /// size-watched while the child runs: a breach kills the child,
    /// then classification waits for the exit status — a natural
    /// non-zero exit stays a source fault (3), otherwise the bound
    /// violation (2) is rui's own enforcement.
    fn call(
        &mut self,
        args: &[&std::ffi::OsStr],
        watch: &[(&std::path::Path, u64, &'static str)],
        timeout: Duration,
    ) -> Result<CallOutput, SourceError> {
        // The declared store must exist before the child is spawned:
        // the producer auto-creates an empty store at a missing `--db`
        // path (taisan#546), which a fresh home would then commit as a
        // silent empty sync. Refusing here fails the call explicitly —
        // a local precondition fault (class 4), never a source fault.
        let db_path = std::path::Path::new(&self.db);
        match db_path.metadata() {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => {
                return Err(SourceError::Local(format!(
                    "declared store path is not a regular file: {}",
                    db_path.display()
                )));
            }
            Err(e) => {
                return Err(SourceError::Local(format!(
                    "declared store path not found: {}: {e}",
                    db_path.display()
                )));
            }
        }
        let mut child = std::process::Command::new(&self.bin)
            .arg("--config")
            .arg(&self.config)
            .arg("--db")
            .arg(&self.db)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| {
                SourceError::Unavailable(format!("spawn {}: {e}", self.bin.to_string_lossy()))
            })?;

        // stdout keeps the first `cap + 1` bytes — one past the bound
        // marks the call over-bound without an unbounded allocation.
        let stdout_drain = child.stdout.take().map(|mut pipe| {
            use std::io::Read;
            let cap = self.max_stdout_bytes;
            let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let shared = std::sync::Arc::clone(&buf);
            let handle = std::thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                            let room = (cap as usize).saturating_add(1).saturating_sub(guard.len());
                            if room > 0 {
                                guard.extend_from_slice(&chunk[..n.min(room)]);
                            }
                        }
                    }
                }
            });
            (buf, handle)
        });
        // stderr is producer-controlled text: the drain keeps the
        // pipe moving so a verbose producer can never stall on a full
        // pipe, fill the disk, or change the answer — the child is
        // never killed for stderr volume, and the bytes are discarded
        // because diagnostics never carry producer output.
        let stderr_drain = child.stderr.take().map(|mut pipe| {
            use std::io::Read;
            let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let shared = std::sync::Arc::clone(&buf);
            let handle = std::thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                            guard.extend_from_slice(&chunk[..n]);
                            if guard.len() > STDERR_CAP * 2 {
                                let excess = guard.len() - STDERR_CAP;
                                guard.drain(..excess);
                            }
                        }
                    }
                }
            });
            (buf, handle)
        });

        let deadline = std::time::Instant::now() + timeout;
        let mut bound_breach: Option<(&'static str, u64)> = None;
        let mut we_killed = false;
        let status = 'status: loop {
            match child.try_wait() {
                Ok(Some(status)) => break 'status status,
                Ok(None) if std::time::Instant::now() < deadline => {
                    // Bound disk consumption while the child still
                    // runs — best-effort; the post-exit checks are the
                    // hard bound. A watched file (the artifact
                    // --output) past its cap kills the child; the
                    // classification waits for the exit status below
                    // so a producer that crashed on its own stays a
                    // source fault. stdout/stderr volume is drained,
                    // never a kill reason.
                    for &(path, cap, name) in watch {
                        if std::fs::metadata(path)
                            .map(|m| m.len() > cap)
                            .unwrap_or(false)
                        {
                            bound_breach = Some((name, cap));
                            we_killed = true;
                            let _ = child.kill();
                            match child.wait() {
                                Ok(status) => break 'status status,
                                Err(e) => {
                                    return Err(SourceError::Unavailable(format!(
                                        "wait on source call after bound kill: {e}"
                                    )));
                                }
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SourceError::Timeout(format!(
                        "source call exceeded {:?}",
                        timeout
                    )));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SourceError::Unavailable(format!(
                        "wait on source call: {e}"
                    )));
                }
            }
        };

        // stderr bytes are drained to keep the pipe moving but never
        // surface — diagnostics carry codes, counts, and safe
        // identifiers, never producer-controlled text.
        let _ = collect_drain(stderr_drain);
        let stdout = collect_drain(stdout_drain);

        // Did rui's kill decide the exit? On unix our SIGKILL leaves
        // no exit code, so a status carrying one is the child's own
        // failure — kill() on an exited child is a no-op and the real
        // code survives. Elsewhere the kill is taken as landed
        // (best effort; the ambiguous window is one poll tick).
        #[cfg(unix)]
        let kill_landed = we_killed && status.code().is_none();
        #[cfg(not(unix))]
        let kill_landed = we_killed;

        // A natural non-zero exit is a source fault even when a bound
        // was also exceeded — the producer died on its own.
        if bound_breach.is_some() && !kill_landed && !status.success() {
            return Err(SourceError::Unavailable(
                "source exited during a bound-limited call".to_string(),
            ));
        }

        // stdout volume never killed the child, so the exit status is
        // always the producer's own: over-bound + clean exit (or a
        // landed bound kill) is the bound violation (2); over-bound +
        // a crash is the source fault first (3). Deterministic — no
        // watch race.
        if stdout.len() as u64 > self.max_stdout_bytes {
            if status.success() || kill_landed {
                return Err(SourceError::Bound(format!(
                    "limit_exceeded: export_json_bytes during source-call (cap {} bytes)",
                    self.max_stdout_bytes
                )));
            }
            return Err(SourceError::Unavailable(
                "source exited non-zero after writing over-bound output".to_string(),
            ));
        }

        Ok(CallOutput {
            stdout,
            exit_ok: status.success(),
            bound_breach: if kill_landed { bound_breach } else { None },
        })
    }

    /// Decode a source envelope, or classify a call whose stdout carried
    /// nothing decodable. `exit_ok` distinguishes a producer that
    /// crashed mid-answer (source fault → 3) from one that completed
    /// with contract-violating output (bound violation → 2). When an
    /// envelope does decode it is authoritative either way — an error
    /// envelope carries the producer's structured reason.
    fn decode_or_unavailable<T>(
        out: &CallOutput,
        decode: impl FnOnce(&[u8]) -> Result<T, ValidationError>,
    ) -> Result<T, SourceError> {
        match decode(&out.stdout) {
            Ok(d) => Ok(d),
            // rui's own bound kill truncated the call — the observed
            // violation is the answer, not the killed exit status.
            Err(_) if out.bound_breach.is_some() => Err(SourceError::Bound(format!(
                "limit_exceeded: {} during source-call (cap {} bytes)",
                out.bound_breach.map(|(n, _)| n).unwrap_or("bound"),
                out.bound_breach.map(|(_, c)| c).unwrap_or(0),
            ))),
            Err(e) if !out.exit_ok => Err(SourceError::Unavailable(format!(
                "source exited with undecodable output ({e})"
            ))),
            Err(e) => Err(SourceError::Invalid(e)),
        }
    }
}

impl EvidenceSource for ProcessSource {
    fn export_page(
        &mut self,
        request: &ExportRequest,
        timeout: Duration,
    ) -> Result<FetchedPage, SourceError> {
        let mut args: Vec<std::ffi::OsString> = vec![
            "evidence".into(),
            "export".into(),
            "--limit".into(),
            request.limit.to_string().into(),
        ];
        match (&request.after, &request.cursor) {
            // Neither token is the initial export — valid.
            (Some(after), None) => args.extend(["--after".into(), after.clone().into()]),
            (None, Some(cursor)) => args.extend(["--cursor".into(), cursor.clone().into()]),
            (None, None) => {}
            // Wire validation rejects both-set requests before the
            // adapter is asked; a both-set pair here is a caller bug.
            (Some(_), Some(_)) => {
                return Err(SourceError::Invalid(ValidationError::InvalidRequest));
            }
        }
        let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsString::as_os_str).collect();
        let out = self.call(&args, &[], timeout)?;
        let envelope =
            Self::decode_or_unavailable(&out, |raw| decode_and_validate_export(raw, request))?;
        let as_of = envelope.as_of;
        match envelope.status {
            crate::protocol::QueryStatus::Accepted => Ok(FetchedPage {
                raw: out.stdout,
                page: envelope.result.expect("accepted envelope carries a page"),
                as_of,
            }),
            crate::protocol::QueryStatus::Error => Err(SourceError::Protocol(
                envelope.reason.expect("error envelope carries a reason"),
            )),
        }
    }

    fn fetch_artifact(
        &mut self,
        request: &ArtifactRequest,
        timeout: Duration,
    ) -> Result<Vec<u8>, SourceError> {
        // The call's scratch dir also holds the producer's output file —
        // it drops (removing leftovers) when this function returns.
        self.temp_counter = self.temp_counter.wrapping_add(1);
        let dir = CallDir::create(self.temp_counter)?;
        let output_path = dir.path.join("artifact");
        let args: Vec<std::ffi::OsString> = vec![
            "evidence".into(),
            "artifact".into(),
            "--id".into(),
            request.artifact_id.clone().into(),
            "--sha256".into(),
            request.sha256.clone().into(),
            "--output".into(),
            output_path.clone().into_os_string(),
        ];
        let args_refs: Vec<&std::ffi::OsStr> =
            args.iter().map(std::ffi::OsString::as_os_str).collect();
        // The producer's output file may not exceed the contractual
        // artifact cap — past it, kill early instead of after filling
        // the disk (an exactly-MAX+1 file is still caught by the
        // post-call length check).
        let watch = [(
            output_path.as_path(),
            crate::protocol::MAX_ARTIFACT_BYTES as u64,
            "artifact output",
        )];
        let out = self.call(&args_refs, &watch, timeout)?;
        let envelope = Self::decode_or_unavailable(&out, decode_artifact_envelope)?;
        // A bound kill that still produced a decodable envelope is
        // still the bound violation — class 2, not whatever the
        // truncated artifact file would report below.
        if let Some((name, cap)) = out.bound_breach {
            return Err(SourceError::Bound(format!(
                "limit_exceeded: {name} during source-call (cap {cap} bytes)"
            )));
        }
        let result = match envelope.status {
            crate::protocol::QueryStatus::Accepted => {
                envelope.result.expect("accepted envelope carries a result")
            }
            crate::protocol::QueryStatus::Error => {
                return Err(SourceError::Protocol(
                    envelope.reason.expect("error envelope carries a reason"),
                ));
            }
        };
        if result.descriptor.artifact_id != request.artifact_id {
            return Err(SourceError::Invalid(
                ValidationError::ArtifactIdentityMismatch,
            ));
        }
        if result.descriptor.sha256 != request.sha256 {
            return Err(SourceError::Invalid(ValidationError::ArtifactDigest));
        }
        // Delivery taxonomy: an absent or SHORT file means the source
        // could not deliver the bytes it accepted (source fault → 3);
        // a LONGER file is a contract violation (bound → 2). The read
        // is capped at the declared count, so a long file surfaces as
        // `Over` — the declared count is wire-validated ≤ 8 MiB, so
        // the cap never produces an unbounded allocation.
        let bytes = read_capped(&output_path, result.bytes_written).map_err(|e| match e {
            CappedRead::Io(e) => SourceError::Unavailable(format!(
                "source accepted but produced no readable artifact output: {e}"
            )),
            CappedRead::Over => SourceError::Invalid(ValidationError::ArtifactLength),
        })?;
        if bytes.len() as u64 != result.bytes_written {
            return Err(SourceError::Unavailable(format!(
                "source accepted but delivered {} of {} declared artifact bytes",
                bytes.len(),
                result.bytes_written
            )));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ErrorCode, ProtocolVersion};
    use serde_json::json;
    use std::path::Path;

    fn fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
    }

    fn doc(rel: &str) -> Vec<u8> {
        std::fs::read(fixture_dir().join(rel)).unwrap()
    }

    fn request_after(page: &ExportPage) -> ExportRequest {
        ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: page.next_cursor.clone(),
            limit: 100,
        }
    }

    fn populated_source() -> FixtureSource {
        let mut source = FixtureSource::new();
        source.push_export_doc(doc("populated/export-page-01.json"));
        source.push_export_doc(doc("populated/export-page-02.json"));
        source
    }

    /// Replay one populated page with `mutate` applied to its decoded
    /// page object, keeping the recorded request intact.
    fn export_with_page(
        mutate: impl FnOnce(&mut serde_json::Value),
    ) -> Result<FetchedPage, SourceError> {
        let mut doc_value: serde_json::Value =
            serde_json::from_slice(&doc("populated/export-page-01.json")).unwrap();
        mutate(
            doc_value
                .get_mut("envelope")
                .unwrap()
                .get_mut("result")
                .unwrap(),
        );
        let request: ExportRequest = serde_json::from_value(doc_value["request"].clone()).unwrap();
        let mut source = FixtureSource::new();
        source.push_export_doc(serde_json::to_vec(&doc_value).unwrap());
        source.export_page(&request, Duration::from_secs(30))
    }

    /// Register the fixture artifact receipt after `mutate`, keeping the
    /// recorded request intact so a case can diverge only the response.
    fn artifact_with(
        mutate: impl FnOnce(&mut serde_json::Value),
    ) -> (FixtureSource, ArtifactRequest) {
        let mut doc_value: serde_json::Value =
            serde_json::from_slice(&doc("artifacts/fetch-observations.json")).unwrap();
        mutate(&mut doc_value);
        let request: ArtifactRequest =
            serde_json::from_value(doc_value["request"].clone()).unwrap();
        let payload = std::fs::read(fixture_dir().join("artifacts/observations.json")).unwrap();
        let mut source = FixtureSource::new();
        source.push_artifact(
            request.artifact_id.clone(),
            serde_json::to_vec(&doc_value).unwrap(),
            payload,
        );
        (source, request)
    }

    #[test]
    fn replays_multi_page_sequence_with_pinned_snapshot() {
        let mut source = populated_source();
        let mut request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: None,
            limit: 100,
        };
        let first = source
            .export_page(&request, Duration::from_secs(30))
            .unwrap();
        assert!(first.page.next_cursor.is_some());
        request = request_after(&first.page);
        let second = source
            .export_page(&request, Duration::from_secs(30))
            .unwrap();
        // Mid-sequence snapshot pinning: both pages share snapshot_seq
        // even though the fixture models a moving source.
        assert_eq!(first.page.snapshot_seq, second.page.snapshot_seq);
        assert_eq!(first.page.snapshot_id, second.page.snapshot_id);
        assert!(second.page.checkpoint.is_some());
    }

    #[test]
    fn raw_is_response_envelope_only() {
        let mut source = populated_source();
        let request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: None,
            limit: 100,
        };
        let fetched = source
            .export_page(&request, Duration::from_secs(30))
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fetched.raw).unwrap();
        assert!(value.get("request").is_none(), "raw leaked the request doc");
        assert_eq!(value["status"], "accepted");
    }

    #[test]
    fn error_envelopes_surface_protocol_errors() {
        let mut source = FixtureSource::new();
        source.push_export_doc(doc("errors/checkpoint-expired.json"));
        let request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: Some("cp-1".to_string()),
            cursor: None,
            limit: 100,
        };
        match source.export_page(&request, Duration::from_secs(30)) {
            Err(SourceError::Protocol(reason)) => {
                assert_eq!(reason.code, ErrorCode::CheckpointExpired);
            }
            other => panic!("expected protocol error, got {other:?}"),
        }
    }

    #[test]
    #[should_panic(expected = "fixture replay")]
    fn request_mismatch_panics() {
        let mut source = populated_source();
        let request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: Some("wrong-cursor".to_string()),
            limit: 100,
        };
        let _ = source.export_page(&request, Duration::from_secs(30));
    }

    #[test]
    #[should_panic(expected = "tape exhausted")]
    fn exhausted_tape_panics() {
        let mut source = FixtureSource::new();
        let request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: None,
            limit: 100,
        };
        let _ = source.export_page(&request, Duration::from_secs(30));
    }

    #[test]
    fn fetch_artifact_returns_payload_bytes() {
        let mut source = FixtureSource::new();
        let payload = std::fs::read(fixture_dir().join("artifacts/observations.json")).unwrap();
        source.push_artifact(
            "observations",
            doc("artifacts/fetch-observations.json"),
            payload.clone(),
        );
        let request = ArtifactRequest {
            protocol_version: ProtocolVersion::V1,
            artifact_id: "observations".to_string(),
            sha256: "f9f5d4445ca6451eee0a0d1e684bcc4859811bac4668e7a04c596434c7d331f4".to_string(),
        };
        let bytes = source
            .fetch_artifact(&request, Duration::from_secs(30))
            .unwrap();
        assert_eq!(bytes, payload);
        assert_eq!(crate::protocol::sha256(&bytes), request.sha256);
    }

    #[test]
    fn fetch_artifact_surfaces_protocol_errors() {
        for (rel, code) in [
            (
                "errors/artifact-unavailable.json",
                ErrorCode::ArtifactUnavailable,
            ),
            (
                "errors/artifact-too-large.json",
                ErrorCode::ArtifactTooLarge,
            ),
            ("errors/digest-mismatch.json", ErrorCode::DigestMismatch),
        ] {
            let mut source = FixtureSource::new();
            source.push_artifact("observations", doc(rel), Vec::new());
            let request = ArtifactRequest {
                protocol_version: ProtocolVersion::V1,
                artifact_id: "observations".to_string(),
                sha256: String::new(),
            };
            match source.fetch_artifact(&request, Duration::from_secs(30)) {
                Err(SourceError::Protocol(reason)) => {
                    assert_eq!(reason.code, code, "{rel}");
                }
                other => panic!("{rel}: expected protocol error, got {other:?}"),
            }
        }
    }

    #[test]
    fn to_rui_error_maps_reason_codes_per_source_contract() {
        // The class-A table in docs/source-contract.md.
        for (code, exit) in [
            (ErrorCode::InvalidCursor, 3),
            (ErrorCode::SnapshotExpired, 3),
            (ErrorCode::ArtifactUnavailable, 3),
            (ErrorCode::StoreUnavailable, 3),
            (ErrorCode::UnsupportedProtocol, 2),
            (ErrorCode::InvalidRequest, 2),
            (ErrorCode::RecordTooLarge, 2),
            (ErrorCode::ArtifactTooLarge, 2),
            (ErrorCode::CheckpointExpired, 5),
            (ErrorCode::InstallationMismatch, 5),
            (ErrorCode::EpochMismatch, 5),
            (ErrorCode::DigestMismatch, 5),
            (ErrorCode::Usage, 2),
            (ErrorCode::Forbidden, 2),
            (ErrorCode::Config, 4),
            (ErrorCode::Store, 4),
        ] {
            let err = SourceError::Protocol(ProtocolError {
                code,
                message: "m".to_string(),
            });
            assert_eq!(err.to_rui_error().exit_code(), exit, "{code:?}");
        }
    }

    #[test]
    fn to_rui_error_maps_every_validation_error_per_source_contract() {
        // The class-A table in docs/source-contract.md. The exhaustive
        // match in classify_validation makes a new variant a compile
        // error; this table makes a wrong class a test failure.
        for (error, exit) in [
            (ValidationError::BodyDigest, 5),               // RM-6
            (ValidationError::ArtifactDigest, 5),           // RM-12
            (ValidationError::ArtifactIdentityMismatch, 5), // RM-7
            (ValidationError::ArtifactUnavailable, 3),      // RM-11
            (ValidationError::ArtifactTooLarge, 2),         // RM-10
            (ValidationError::ArtifactLength, 2),           // RM-10
            (ValidationError::UnsupportedProtocol, 2),      // RM-5
            (ValidationError::InvalidJson, 2),              // RM-5
            (ValidationError::InvalidRequest, 2),           // RM-5
            (ValidationError::InvalidField, 2),             // RM-5
            (ValidationError::PageSize, 2),                 // RM-5
            (ValidationError::PageTokens, 2),               // RM-5
            (ValidationError::Watermark, 2),                // RM-5
            (ValidationError::Ordering, 2),                 // RM-5
            (ValidationError::DuplicateRevision, 2),        // RM-5
            (ValidationError::ConflictingRevision, 5),      // RM-7
            (ValidationError::BodyIdentity, 2),             // RM-5
            (ValidationError::RecordKindMismatch, 2),       // RM-5
            (ValidationError::UnresolvedEndpoint, 2),       // RM-8
        ] {
            let err = SourceError::Invalid(error);
            assert_eq!(err.to_rui_error().exit_code(), exit, "{error:?}");
        }
    }

    #[test]
    fn to_rui_error_maps_transport_variants() {
        for (err, exit) in [
            (SourceError::Unavailable("x".to_string()), 3),
            (SourceError::Timeout("x".to_string()), 3),
        ] {
            assert_eq!(err.to_rui_error().exit_code(), exit, "{err:?}");
        }
    }

    #[test]
    fn tampered_body_fixture_is_a_digest_conflict() {
        // Today's bug: this used to collapse into schema (exit 2).
        let mut source = FixtureSource::new();
        source.push_export_doc(doc("errors/tampered-body.json"));
        let request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: Some("cursor-page-2".to_string()),
            limit: 100,
        };
        let err = source
            .export_page(&request, Duration::from_secs(30))
            .unwrap_err();
        assert!(
            matches!(&err, SourceError::Invalid(ValidationError::BodyDigest)),
            "{err:?}"
        );
        assert_eq!(err.to_rui_error().exit_code(), 5);
    }

    #[test]
    fn unknown_version_bare_page_is_schema() {
        let error = crate::protocol::decode_page(&doc("errors/unknown-version.json")).unwrap_err();
        assert_eq!(error, ValidationError::UnsupportedProtocol);
        assert_eq!(SourceError::Invalid(error).to_rui_error().exit_code(), 2);
    }

    #[test]
    fn conflicting_revision_on_one_page_is_a_conflict() {
        // RM-7: same (source_id, revision_seq) with two revisions.
        let err = export_with_page(|page| {
            page["artifacts"] = json!([]);
            page["links"] = json!([]);
            page["gaps"] = json!([]);
            let first = page["entities"][0].clone();
            let mut second = first.clone();
            second["revision"] = json!("r2");
            second["change_seq"] = json!(first["change_seq"].as_u64().unwrap() + 1);
            page["entities"] = json!([first, second]);
        })
        .unwrap_err();
        assert!(
            matches!(
                &err,
                SourceError::Invalid(ValidationError::ArtifactIdentityMismatch)
            ),
            "{err:?}"
        );
        assert_eq!(err.to_rui_error().exit_code(), 5);
    }

    #[test]
    fn descriptor_field_violations_stay_schema_class() {
        let blank = export_with_page(|page| {
            page["artifacts"][0]["artifact_id"] = json!(" ");
        })
        .unwrap_err();
        assert!(
            matches!(&blank, SourceError::Invalid(ValidationError::InvalidField)),
            "{blank:?}"
        );
        assert_eq!(blank.to_rui_error().exit_code(), 2);

        let non_hex = export_with_page(|page| {
            page["artifacts"][0]["sha256"] = serde_json::Value::String("zz".repeat(32));
        })
        .unwrap_err();
        assert!(
            matches!(
                &non_hex,
                SourceError::Invalid(ValidationError::InvalidField)
            ),
            "{non_hex:?}"
        );
        assert_eq!(non_hex.to_rui_error().exit_code(), 2);

        let foreign = export_with_page(|page| {
            page["artifacts"][0]["identity"]["installation_id"] = json!("other-inst");
        })
        .unwrap_err();
        assert!(
            matches!(
                &foreign,
                SourceError::Invalid(ValidationError::InvalidField)
            ),
            "{foreign:?}"
        );
        assert_eq!(foreign.to_rui_error().exit_code(), 2);
    }

    #[test]
    fn artifact_receipt_failures_keep_contract_classes() {
        let (mut source, request) = artifact_with(|doc| {
            doc["envelope"]["result"]["descriptor"]["artifact_id"] = json!("other");
        });
        let err = source
            .fetch_artifact(&request, Duration::from_secs(30))
            .unwrap_err();
        assert!(
            matches!(
                &err,
                SourceError::Invalid(ValidationError::ArtifactIdentityMismatch)
            ),
            "{err:?}"
        );
        assert_eq!(err.to_rui_error().exit_code(), 5);

        let (mut source, request) = artifact_with(|doc| {
            doc["envelope"]["result"]["descriptor"]["sha256"] =
                serde_json::Value::String("0".repeat(64));
        });
        let err = source
            .fetch_artifact(&request, Duration::from_secs(30))
            .unwrap_err();
        assert!(
            matches!(&err, SourceError::Invalid(ValidationError::ArtifactDigest)),
            "{err:?}"
        );
        assert_eq!(err.to_rui_error().exit_code(), 5);

        let (mut source, request) = artifact_with(|doc| {
            doc["envelope"]["result"]["descriptor"]["availability"] = json!("unavailable");
        });
        let err = source
            .fetch_artifact(&request, Duration::from_secs(30))
            .unwrap_err();
        assert!(
            matches!(
                &err,
                SourceError::Invalid(ValidationError::ArtifactUnavailable)
            ),
            "{err:?}"
        );
        assert_eq!(err.to_rui_error().exit_code(), 3);

        let (mut source, request) = artifact_with(|doc| {
            doc["envelope"]["result"]["bytes_written"] = json!(4103);
        });
        let err = source
            .fetch_artifact(&request, Duration::from_secs(30))
            .unwrap_err();
        assert!(
            matches!(&err, SourceError::Invalid(ValidationError::ArtifactLength)),
            "{err:?}"
        );
        assert_eq!(err.to_rui_error().exit_code(), 2);

        let (mut source, request) = artifact_with(|doc| {
            doc["envelope"]["result"]["descriptor"]["byte_length"] =
                json!(crate::protocol::MAX_ARTIFACT_BYTES as u64 + 1);
        });
        let err = source
            .fetch_artifact(&request, Duration::from_secs(30))
            .unwrap_err();
        assert!(
            matches!(
                &err,
                SourceError::Invalid(ValidationError::ArtifactTooLarge)
            ),
            "{err:?}"
        );
        assert_eq!(err.to_rui_error().exit_code(), 2);
    }

    #[test]
    fn zero_byte_artifact_is_accepted_only_when_its_digest_verifies() {
        let empty = Vec::new();
        let digest = crate::protocol::sha256(&empty);
        let mut doc_value: serde_json::Value =
            serde_json::from_slice(&doc("artifacts/fetch-observations.json")).unwrap();
        doc_value["envelope"]["result"]["descriptor"]["sha256"] = json!(digest);
        doc_value["envelope"]["result"]["descriptor"]["byte_length"] = json!(0);
        doc_value["envelope"]["result"]["bytes_written"] = json!(0);
        doc_value["request"]["sha256"] = json!(digest);
        let request: ArtifactRequest =
            serde_json::from_value(doc_value["request"].clone()).unwrap();
        let mut source = FixtureSource::new();
        source.push_artifact(
            request.artifact_id.clone(),
            serde_json::to_vec(&doc_value).unwrap(),
            empty.clone(),
        );
        let bytes = source
            .fetch_artifact(&request, Duration::from_secs(30))
            .unwrap();
        assert!(bytes.is_empty());
        assert_eq!(crate::protocol::sha256(&bytes), request.sha256);
    }

    #[test]
    fn bare_accepted_doc_replays_verbatim_bytes() {
        // A bare envelope doc replays its input bytes untouched —
        // receipts keep the response byte-for-byte.
        let doc_value: serde_json::Value =
            serde_json::from_slice(&doc("populated/export-page-01.json")).unwrap();
        let bare = serde_json::to_string_pretty(&doc_value["envelope"]).unwrap();
        assert!(bare.contains('\n'), "pretty bytes differ from canonical");

        let mut source = FixtureSource::new();
        source.push_export_doc(bare.clone().into_bytes());
        let request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: None,
            limit: 100,
        };
        let fetched = source
            .export_page(&request, Duration::from_secs(30))
            .unwrap();
        assert_eq!(fetched.raw, bare.into_bytes());
    }

    #[test]
    #[should_panic(expected = "must not carry a request field")]
    fn bare_doc_with_request_panics() {
        let mut source = FixtureSource::new();
        source.push_export_doc(br#"{"request": {"limit": 1}, "status": "error"}"#.to_vec());
    }

    #[test]
    #[should_panic(expected = "pushed twice")]
    fn duplicate_artifact_push_panics() {
        let mut source = FixtureSource::new();
        source.push_artifact("a", doc("errors/artifact-unavailable.json"), Vec::new());
        source.push_artifact("a", doc("errors/artifact-unavailable.json"), Vec::new());
    }
}

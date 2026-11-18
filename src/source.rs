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
//! structured reason; undecodable output, transport failure and timeouts
//! surface separately. The sync engine (s4) maps reason codes to exit
//! classes per `docs/source-contract.md`.

use crate::output::RuiError;
use crate::protocol::{
    ArtifactRequest, ExportPage, ExportRequest, ProtocolError, decode_and_validate_export,
    decode_artifact_envelope,
};
use std::collections::{HashMap, VecDeque};

/// One export page plus the raw response bytes receipts store verbatim.
#[derive(Debug)]
pub struct FetchedPage {
    /// The verbatim response envelope bytes — what P2 writes to
    /// `staging/<sync-id>/pages/` and later promotes to `receipts/`.
    pub raw: Vec<u8>,
    /// The decoded, wire-validated page.
    pub page: ExportPage,
}

/// A failure at the source boundary.
#[derive(Debug)]
pub enum SourceError {
    /// The source answered a well-formed error envelope; `reason` is the
    /// producer's structured code (`checkpoint_expired`, `digest_mismatch`,
    /// ...). Reason-code → exit-class mapping is the sync engine's job.
    Protocol(ProtocolError),
    /// Response bytes failed envelope decode or wire validation.
    Malformed(String),
    /// The source could not be reached at all (spawn/IO failure).
    Unavailable(String),
    /// The per-call deadline was exceeded.
    Timeout(String),
}

impl SourceError {
    /// Map to the process-level error taxonomy. Structured reason codes
    /// carry no fixed class — `digest_mismatch` is a conflict while
    /// `artifact_unavailable` is a source failure — so only the
    /// non-protocol variants classify here; protocol reasons default to
    /// the conflict class and the sync engine refines by code.
    pub fn to_rui_error(&self) -> RuiError {
        match self {
            Self::Protocol(reason) => RuiError::conflict(format!(
                "source returned {}: {}",
                code_name(reason),
                reason.message
            )),
            Self::Malformed(msg) => RuiError::schema(format!("malformed source response: {msg}")),
            Self::Unavailable(msg) => RuiError::source_unavailable(msg.clone()),
            Self::Timeout(msg) => RuiError::source_timeout(msg.clone()),
        }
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
pub trait EvidenceSource {
    /// Fetch the next export page for `request` (initial or cursor /
    /// checkpoint continuation). Success yields raw + validated page;
    /// structured producer errors surface as `SourceError::Protocol`.
    fn export_page(&mut self, request: &ExportRequest) -> Result<FetchedPage, SourceError>;

    /// Fetch one artifact's bytes for `request`. The digest check is the
    /// caller's job (object store); this call returns the raw payload.
    fn fetch_artifact(&mut self, request: &ArtifactRequest) -> Result<Vec<u8>, SourceError>;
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
        let doc: serde_json::Value =
            serde_json::from_slice(&doc.into()).expect("export doc is not JSON");
        let (request, envelope) = split_doc(&doc);
        let request = request
            .map(|v| serde_json::from_value::<ExportRequest>(v).expect("doc request is malformed"));
        self.export_docs.push_back(ExportDoc { request, envelope });
    }

    /// Register one artifact: `envelope` is the fixture doc (either
    /// shape), `payload` the artifact bytes the source would send.
    pub fn push_artifact(
        &mut self,
        artifact_id: impl Into<String>,
        envelope: impl Into<Vec<u8>>,
        payload: impl Into<Vec<u8>>,
    ) {
        let doc: serde_json::Value =
            serde_json::from_slice(&envelope.into()).expect("artifact doc is not JSON");
        let (request, envelope) = split_doc(&doc);
        let request = request.map(|v| {
            serde_json::from_value::<ArtifactRequest>(v).expect("doc request is malformed")
        });
        self.artifacts.insert(
            artifact_id.into(),
            ArtifactDoc {
                request,
                envelope,
                payload: payload.into(),
            },
        );
    }
}

/// Split a fixture doc into its optional recorded request and the raw
/// response envelope bytes. Accept cases carry `{request,envelope}`;
/// error cases are bare envelopes.
fn split_doc(doc: &serde_json::Value) -> (Option<serde_json::Value>, Vec<u8>) {
    match doc.get("envelope") {
        Some(envelope) => (
            doc.get("request").cloned(),
            serde_json::to_vec(envelope).expect("envelope reserializes"),
        ),
        None => (
            doc.get("request").cloned(),
            serde_json::to_vec(doc).expect("doc reserializes"),
        ),
    }
}

impl EvidenceSource for FixtureSource {
    fn export_page(&mut self, request: &ExportRequest) -> Result<FetchedPage, SourceError> {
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
        let envelope = decode_and_validate_export(&doc.envelope, request)
            .map_err(|e| SourceError::Malformed(format!("{e:?}")))?;
        match envelope.status {
            crate::protocol::QueryStatus::Accepted => Ok(FetchedPage {
                raw: doc.envelope,
                page: envelope.result.expect("accepted envelope carries a page"),
            }),
            crate::protocol::QueryStatus::Error => Err(SourceError::Protocol(
                envelope.reason.expect("error envelope carries a reason"),
            )),
        }
    }

    fn fetch_artifact(&mut self, request: &ArtifactRequest) -> Result<Vec<u8>, SourceError> {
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
        let envelope = decode_artifact_envelope(&doc.envelope)
            .map_err(|e| SourceError::Malformed(format!("{e:?}")))?;
        match envelope.status {
            crate::protocol::QueryStatus::Error => Err(SourceError::Protocol(
                envelope.reason.expect("error envelope carries a reason"),
            )),
            crate::protocol::QueryStatus::Accepted => {
                let result = envelope.result.expect("accepted envelope carries a result");
                if result.descriptor.artifact_id != request.artifact_id
                    || result.descriptor.sha256 != request.sha256
                {
                    return Err(SourceError::Malformed(format!(
                        "fixture artifact {:?} does not match the request",
                        result.descriptor.artifact_id
                    )));
                }
                Ok(doc.payload.clone())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ErrorCode, ProtocolVersion};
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

    #[test]
    fn replays_multi_page_sequence_with_pinned_snapshot() {
        let mut source = populated_source();
        let mut request = ExportRequest {
            protocol_version: ProtocolVersion::V1,
            after: None,
            cursor: None,
            limit: 100,
        };
        let first = source.export_page(&request).unwrap();
        assert!(first.page.next_cursor.is_some());
        request = request_after(&first.page);
        let second = source.export_page(&request).unwrap();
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
        let fetched = source.export_page(&request).unwrap();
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
        match source.export_page(&request) {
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
        let _ = source.export_page(&request);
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
        let _ = source.export_page(&request);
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
            sha256: "9a2817bc9a40f532c1c640626717f6ac944e31ff622684885ff124f399f0adb2".to_string(),
        };
        let bytes = source.fetch_artifact(&request).unwrap();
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
            match source.fetch_artifact(&request) {
                Err(SourceError::Protocol(reason)) => {
                    assert_eq!(reason.code, code, "{rel}");
                }
                other => panic!("{rel}: expected protocol error, got {other:?}"),
            }
        }
    }
}

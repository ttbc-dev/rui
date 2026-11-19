use crate::protocol::*;
use ValidationError::*;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationError {
    UnsupportedProtocol,
    InvalidJson,
    InvalidRequest,
    InvalidField,
    PageSize,
    PageTokens,
    Watermark,
    Ordering,
    DuplicateRevision,
    ConflictingRevision,
    BodyDigest,
    BodyIdentity,
    RecordKindMismatch,
    UnresolvedEndpoint,
    ArtifactIdentityMismatch,
    ArtifactUnavailable,
    ArtifactTooLarge,
    ArtifactLength,
    ArtifactDigest,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ValidationError {}

fn require(ok: bool, error: ValidationError) -> Result<(), ValidationError> {
    if ok { Ok(()) } else { Err(error) }
}
fn token(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 1024
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn reference(r: &RevisionRef) -> bool {
    token(&r.source_id) && token(&r.revision)
}

pub fn decode_page(raw: &[u8]) -> Result<ExportPage, ValidationError> {
    require(raw.len() <= MAX_PAGE_BYTES, PageSize)?;
    #[derive(Deserialize)]
    struct Header {
        protocol_version: String,
    }
    let header: Header = serde_json::from_slice(raw).map_err(|_| InvalidJson)?;
    require(header.protocol_version == PROTOCOL, UnsupportedProtocol)?;
    serde_json::from_slice(raw).map_err(|_| InvalidJson)
}

pub fn validate_request(request: &ExportRequest) -> Result<(), ValidationError> {
    require(
        !(request.after.is_some() && request.cursor.is_some())
            && request.after.as_deref().is_none_or(token)
            && request.cursor.as_deref().is_none_or(token)
            && (1..=MAX_RECORDS).contains(&usize::from(request.limit)),
        InvalidRequest,
    )
}

fn record_key(record: &Record, kind: RecordKind) -> (u64, RecordKind, &str, &str) {
    (record.change_seq, kind, &record.source_id, &record.revision)
}

/// Within one source, revision and revision_seq identify each other in both
/// directions. Records and artifact identities share this mapping on a page.
#[derive(Default)]
struct RevisionBindings {
    by_revision: std::collections::BTreeMap<(String, String), u64>,
    by_sequence: std::collections::BTreeMap<(String, u64), String>,
}
impl RevisionBindings {
    fn check(&mut self, source: &str, revision: &str, seq: u64) -> Result<(), ValidationError> {
        let mapped_seq = self
            .by_revision
            .entry((source.into(), revision.into()))
            .or_insert(seq);
        let mapped_rev = self
            .by_sequence
            .entry((source.into(), seq))
            .or_insert_with(|| revision.into());
        require(
            *mapped_seq == seq && mapped_rev == revision,
            ArtifactIdentityMismatch,
        )
    }
}

pub fn validate_page(request: &ExportRequest, page: &ExportPage) -> Result<(), ValidationError> {
    validate_request(request)?;
    require(
        page.entities.len() + page.links.len() <= usize::from(request.limit)
            && page.artifacts.len() <= 2000
            && page.gaps.len() <= 2000,
        PageSize,
    )?;
    require(
        page.next_cursor.is_some() != page.checkpoint.is_some()
            && page.next_cursor.as_deref().is_none_or(token)
            && page.checkpoint.as_deref().is_none_or(token)
            && (page.next_cursor.is_none() || !page.entities.is_empty() || !page.links.is_empty()),
        PageTokens,
    )?;
    require(
        [&page.installation_id, &page.store_epoch, &page.snapshot_id]
            .into_iter()
            .all(|s| token(s)),
        InvalidField,
    )?;
    require(
        page.retained_from_seq <= page.snapshot_seq
            && page.after_seq.is_none_or(|seq| {
                seq <= page.snapshot_seq && seq.saturating_add(1) >= page.retained_from_seq
            }),
        Watermark,
    )?;
    require(
        request.cursor.is_some() || (request.after.is_some() == page.after_seq.is_some()),
        InvalidRequest,
    )?;
    let mut seen_revisions = std::collections::BTreeMap::new();
    let mut revision_bindings = RevisionBindings::default();
    let mut source_refs = Vec::new();
    for (kind, records) in [
        (RecordKind::Entity, &page.entities),
        (RecordKind::Link, &page.links),
    ] {
        require(
            records
                .windows(2)
                .all(|pair| record_key(&pair[0], kind) <= record_key(&pair[1], kind)),
            Ordering,
        )?;
        for record in records {
            require(
                record.change_seq >= page.retained_from_seq
                    && record.change_seq <= page.snapshot_seq
                    && page.after_seq.is_none_or(|seq| record.change_seq > seq),
                Watermark,
            )?;
            if let Some(previous) =
                seen_revisions.insert((&record.source_id, &record.revision), &record.body_sha256)
            {
                // RM-7: same identity with two digests is a conflict;
                // an identical redelivery is still a duplicate.
                return Err(if previous == &record.body_sha256 {
                    ValidationError::DuplicateRevision
                } else {
                    ValidationError::ConflictingRevision
                });
            }
            revision_bindings.check(&record.source_id, &record.revision, record.revision_seq)?;
            source_refs.extend(parse_record(record, kind)?.source_refs);
        }
    }
    let mut seen_descriptors = std::collections::BTreeMap::new();
    for a in &page.artifacts {
        require(
            a.identity.installation_id == page.installation_id
                && a.identity.store_epoch == page.store_epoch,
            InvalidField,
        )?;
        revision_bindings.check(
            &a.identity.source_id,
            &a.identity.revision,
            a.identity.revision_seq,
        )?;
        validate_descriptor(a)?;
        if let Some(previous) = seen_descriptors.insert(&a.artifact_id, a) {
            require(previous == a, repeated_descriptor_error(previous, a))?;
        }
    }
    for source_ref in &source_refs {
        if let Some(descriptor) = seen_descriptors.get(&source_ref.artifact_id) {
            require(
                descriptor.sha256 == source_ref.sha256,
                ArtifactIdentityMismatch,
            )?;
        }
    }
    for gap in &page.gaps {
        require(
            token(&gap.reason)
                && match &gap.scope {
                    GapScope::Revision { record } => reference(record),
                    GapScope::Artifact {
                        artifact_id,
                        sha256,
                    } => token(artifact_id) && digest(sha256),
                    GapScope::History { before_seq } => {
                        *before_seq == page.retained_from_seq
                            && gap.code == GapCode::RetentionExpired
                            && gap.evidence_class == EvidenceClass::History
                    }
                },
            InvalidField,
        )?;
    }
    Ok(())
}

/// Validates a complete page sequence: every page against the shared
/// request, identical snapshot pinning across pages, the checkpoint on the
/// final page only, no revision repeated across pages, repeated artifact
/// descriptors identical, no revision gap contradicting an emitted record
/// (a gap on an emitted revision is valid only when it names evidence the
/// record actually lacks — the frozen protocol requires a `body` gap on a
/// finding whose `body` is null and an `intent` gap on a work whose
/// `intent` is null), every emitted record carrying the exact revision gap
/// its absent evidence requires, and — for a full export — every link
/// endpoint
/// resolving to a record in the sequence or to a declared revision gap.
/// Endpoints that may resolve in the retained history preceding a delta
/// checkpoint are unknowable from the wire; consumer sync owns that check.
pub fn validate_page_sequence(
    request: &ExportRequest,
    pages: &[ExportPage],
) -> Result<(), ValidationError> {
    require(!pages.is_empty(), PageTokens)?;
    let first = &pages[0];
    let mut revisions = std::collections::BTreeMap::new();
    let mut emitted_bodies: std::collections::BTreeMap<(String, String), RecordBody> =
        std::collections::BTreeMap::new();
    let mut revision_gaps: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<EvidenceClass>,
    > = std::collections::BTreeMap::new();
    let mut revision_bindings = RevisionBindings::default();
    let mut descriptors: std::collections::BTreeMap<&str, &ArtifactDescriptor> =
        std::collections::BTreeMap::new();
    let mut source_refs = Vec::new();
    let mut endpoints = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        validate_page(request, page)?;
        require(
            page.installation_id == first.installation_id
                && page.store_epoch == first.store_epoch
                && page.snapshot_id == first.snapshot_id,
            InvalidField,
        )?;
        require(
            page.snapshot_seq == first.snapshot_seq
                && page.retained_from_seq == first.retained_from_seq
                && page.after_seq == first.after_seq,
            Watermark,
        )?;
        require(
            page.checkpoint.is_some() == (i + 1 == pages.len()),
            PageTokens,
        )?;
        for (kind, records) in [
            (RecordKind::Entity, &page.entities),
            (RecordKind::Link, &page.links),
        ] {
            for record in records {
                if let Some(previous) = revisions.insert(
                    (record.source_id.clone(), record.revision.clone()),
                    record.body_sha256.as_str(),
                ) {
                    // RM-7: same identity with two digests is a
                    // conflict; an identical redelivery is a duplicate.
                    return Err(if previous == record.body_sha256 {
                        ValidationError::DuplicateRevision
                    } else {
                        ValidationError::ConflictingRevision
                    });
                }
                revision_bindings.check(
                    &record.source_id,
                    &record.revision,
                    record.revision_seq,
                )?;
                let body = parse_record(record, kind)?;
                if let RecordData::Link { from, to, .. } = &body.data {
                    for endpoint in [from, to] {
                        endpoints.push((endpoint.source_id.clone(), endpoint.revision.clone()));
                    }
                }
                source_refs.extend(body.source_refs.iter().cloned());
                emitted_bodies.insert((record.source_id.clone(), record.revision.clone()), body);
            }
        }
        for gap in &page.gaps {
            if let GapScope::Revision { record } = &gap.scope {
                revision_gaps
                    .entry((record.source_id.clone(), record.revision.clone()))
                    .or_default()
                    .insert(gap.evidence_class);
            }
        }
        for a in &page.artifacts {
            revision_bindings.check(
                &a.identity.source_id,
                &a.identity.revision,
                a.identity.revision_seq,
            )?;
            if let Some(previous) = descriptors.insert(a.artifact_id.as_str(), a) {
                require(previous == a, repeated_descriptor_error(previous, a))?;
            }
        }
    }
    for source_ref in &source_refs {
        if let Some(descriptor) = descriptors.get(source_ref.artifact_id.as_str()) {
            require(
                descriptor.sha256 == source_ref.sha256,
                ArtifactIdentityMismatch,
            )?;
        }
    }
    for (gapped, classes) in &revision_gaps {
        if let Some(body) = emitted_bodies.get(gapped) {
            for class in classes {
                require(absent_evidence_class(body) == Some(*class), InvalidField)?;
            }
        }
    }
    // The frozen protocol mandates an exact revision gap naming each
    // evidence class an emitted record lacks; the consumer must not
    // synthesize missing producer evidence.
    for (record, body) in &emitted_bodies {
        if let Some(class) = absent_evidence_class(body) {
            require(
                revision_gaps
                    .get(record)
                    .is_some_and(|classes| classes.contains(&class)),
                InvalidField,
            )?;
        }
    }
    if first.after_seq.is_none() {
        for endpoint in &endpoints {
            require(
                revisions.contains_key(endpoint) || revision_gaps.contains_key(endpoint),
                UnresolvedEndpoint,
            )?;
        }
    }
    Ok(())
}

/// The evidence class an emitted record body lacks, if any. The frozen
/// protocol mandates an exact revision gap of class `body` for a finding
/// whose `body` is null and of class `intent` for a work whose `intent`
/// is null; a gap claiming any other absence on an emitted revision
/// contradicts the record.
fn absent_evidence_class(body: &RecordBody) -> Option<EvidenceClass> {
    match &body.data {
        RecordData::Entity {
            entity: EntityPayload::FindingOccurrence { body: None, .. },
        } => Some(EvidenceClass::Body),
        RecordData::Entity {
            entity: EntityPayload::Work { intent: None, .. },
        } => Some(EvidenceClass::Intent),
        _ => None,
    }
}

pub fn parse_record(r: &Record, kind: RecordKind) -> Result<RecordBody, ValidationError> {
    require(
        token(&r.source_id) && token(&r.revision) && r.revision_seq > 0,
        InvalidField,
    )?;
    require(
        digest(&r.body_sha256) && sha256(r.body_json.as_bytes()) == r.body_sha256,
        BodyDigest,
    )?;
    let body: RecordBody = serde_json::from_str(&r.body_json).map_err(|_| InvalidJson)?;
    require(
        (
            body.source_id.as_str(),
            body.revision.as_str(),
            body.revision_seq,
        ) == (r.source_id.as_str(), r.revision.as_str(), r.revision_seq),
        BodyIdentity,
    )?;
    let data_kind = match &body.data {
        RecordData::Entity { .. } | RecordData::EntityTombstone { .. } => RecordKind::Entity,
        _ => RecordKind::Link,
    };
    require(
        body.record_kind == kind && data_kind == kind,
        RecordKindMismatch,
    )?;
    require(
        token(&body.work_id) && body.source_refs.len() <= 32,
        InvalidField,
    )?;
    match &body.assertion {
        Assertion::HumanInference {
            author,
            tool,
            version,
            rationale,
        }
        | Assertion::ModelInterpretation {
            author,
            tool,
            version,
            rationale,
        } => require(
            [author, tool, version, rationale]
                .into_iter()
                .all(|s| token(s)),
            InvalidField,
        )?,
        _ => {}
    }
    match &body.data {
        RecordData::EntityTombstone { reason, .. } => {
            require(token(reason) && !body.source_refs.is_empty(), InvalidField)?
        }
        RecordData::Link { from, to, .. } => require(
            !body.source_refs.is_empty() && reference(from) && reference(to),
            InvalidField,
        )?,
        RecordData::LinkTombstone {
            reason, from, to, ..
        } => require(
            token(reason) && !body.source_refs.is_empty() && reference(from) && reference(to),
            InvalidField,
        )?,
        _ => {}
    }
    require(
        body.source_refs
            .iter()
            .all(|r| token(&r.artifact_id) && digest(&r.sha256)),
        InvalidField,
    )?;
    validate_payload(&body)?;
    Ok(body)
}

fn payload_refs(entity: &EntityPayload) -> Vec<&RevisionRef> {
    use EntityPayload::*;
    let mut refs = Vec::new();
    match entity {
        Work {
            requirements,
            constraints,
            dispatch_source,
            ..
        } => {
            refs.extend(requirements.iter().chain(constraints.iter()));
            refs.extend(dispatch_source.iter());
        }
        Execution { work, outcome, .. } => {
            refs.push(work);
            refs.extend(outcome.iter());
        }
        Invocation { execution, .. }
        | ReviewRound { execution, .. }
        | Outcome { execution, .. } => {
            refs.push(execution);
        }
        FindingOccurrence {
            round, invariants, ..
        } => {
            refs.push(round);
            refs.extend(invariants.iter());
        }
        RepairAttempt {
            execution, round, ..
        } => {
            refs.push(execution);
            refs.extend(round.iter());
        }
        Requirement {
            source_revision, ..
        }
        | Invariant {
            source_revision, ..
        } => refs.extend(source_revision.iter()),
        Verification { .. } => {}
    }
    refs
}

fn validate_payload(body: &RecordBody) -> Result<(), ValidationError> {
    use EntityPayload::*;
    let RecordData::Entity { entity } = &body.data else {
        return Ok(());
    };
    let refs = payload_refs(entity);
    require(
        refs.len() <= 500 && refs.iter().all(|r| reference(r)),
        InvalidField,
    )?;
    let valid = match entity {
        Work {
            work_id, version, ..
        } => work_id == &body.work_id && *version > 0,
        Execution {
            execution_id,
            base_head,
            result_head,
            started_at,
            finished_at,
            ..
        } => {
            token(execution_id)
                && [base_head, result_head, started_at, finished_at]
                    .into_iter()
                    .all(|v| v.as_deref().is_none_or(token))
        }
        Invocation {
            invocation_id,
            process_attempt_id,
            ..
        } => token(invocation_id) && token(process_attempt_id),
        ReviewRound {
            round_id,
            change_id,
            reviewed_head,
            observation_id,
            ..
        } => {
            token(round_id)
                && token(change_id)
                && [reviewed_head, observation_id]
                    .into_iter()
                    .all(|v| v.as_deref().is_none_or(token))
        }
        FindingOccurrence {
            occurrence_id,
            source_finding_key,
            reviewed_head,
            category,
            ..
        } => {
            token(occurrence_id)
                && token(source_finding_key)
                && [reviewed_head, category]
                    .into_iter()
                    .all(|v| v.as_deref().is_none_or(token))
        }
        RepairAttempt {
            attempt_id,
            target_head,
            result_head,
            sequence,
            ..
        } => {
            token(attempt_id)
                && sequence.is_none_or(|s| s > 0)
                && [target_head, result_head]
                    .into_iter()
                    .all(|v| v.as_deref().is_none_or(token))
        }
        Verification {
            check_id,
            name,
            tested_head,
            ..
        } => token(check_id) && token(name) && tested_head.as_deref().is_none_or(token),
        Outcome {
            outcome_id, head, ..
        } => token(outcome_id) && head.as_deref().is_none_or(token),
        Requirement {
            requirement_id,
            category,
            ..
        } => token(requirement_id) && category.as_deref().is_none_or(token),
        Invariant {
            invariant_id,
            category,
            ..
        } => token(invariant_id) && category.as_deref().is_none_or(token),
    };
    require(valid, InvalidField)
}

/// Repeated artifact descriptors must be identical. RM-7 takes precedence
/// for the same identity carrying two digests (an integrity conflict); every
/// other non-identical repeat is RM-5, a schema violation — including a
/// repeat whose descriptor is malformed (`docs/source-contract.md:76,79`).
fn repeated_descriptor_error(
    previous: &ArtifactDescriptor,
    current: &ArtifactDescriptor,
) -> ValidationError {
    if previous.identity == current.identity && previous.sha256 != current.sha256 {
        ArtifactDigest
    } else {
        InvalidField
    }
}

pub fn validate_descriptor(a: &ArtifactDescriptor) -> Result<(), ValidationError> {
    let i = &a.identity;
    require(
        [
            &a.artifact_id,
            &a.media_type,
            &i.installation_id,
            &i.store_epoch,
            &i.source_id,
            &i.revision,
        ]
        .into_iter()
        .all(|s| token(s))
            && i.revision_seq > 0
            && digest(&a.sha256),
        InvalidField,
    )?;
    require(
        a.availability != Availability::Available || a.byte_length <= MAX_ARTIFACT_BYTES as u64,
        ArtifactTooLarge,
    )
}
pub fn validate_artifact(a: &ArtifactDescriptor, bytes: &[u8]) -> Result<(), ValidationError> {
    validate_descriptor(a)?;
    require(
        a.availability == Availability::Available,
        ArtifactUnavailable,
    )?;
    require(bytes.len() <= MAX_ARTIFACT_BYTES, ArtifactTooLarge)?;
    require(bytes.len() as u64 == a.byte_length, ArtifactLength)?;
    require(sha256(bytes) == a.sha256, ArtifactDigest)
}
pub fn validate_artifact_request(r: &ArtifactRequest) -> Result<(), ValidationError> {
    require(token(&r.artifact_id) && digest(&r.sha256), InvalidRequest)
}
pub fn validate_artifact_result(
    r: &ArtifactRequest,
    expected: &ArtifactDescriptor,
    result: &ArtifactResult,
    bytes: &[u8],
) -> Result<(), ValidationError> {
    validate_artifact_request(r)?;
    validate_descriptor(expected)?;
    require(
        expected.availability == Availability::Available,
        ArtifactUnavailable,
    )?;
    require(
        same_artifact_binding(expected, &result.descriptor),
        ArtifactIdentityMismatch,
    )?;
    require(
        r.artifact_id == result.descriptor.artifact_id,
        ArtifactIdentityMismatch,
    )?;
    require(r.sha256 == result.descriptor.sha256, ArtifactDigest)?;
    require(
        result.bytes_written == result.descriptor.byte_length,
        ArtifactLength,
    )?;
    validate_artifact(&result.descriptor, bytes)
}

fn same_artifact_binding(a: &ArtifactDescriptor, b: &ArtifactDescriptor) -> bool {
    a.artifact_id == b.artifact_id
        && a.identity == b.identity
        && a.sha256 == b.sha256
        && a.byte_length == b.byte_length
        && a.media_type == b.media_type
}

impl<T> QueryEnvelope<T> {
    /// `accepted` states the snapshot fields an accepted receipt of this
    /// command kind must carry: exports stamp `as_of`/`sources` while
    /// artifact receipts omit both (frozen protocol, envelope section).
    fn validate_query(
        &self,
        kind: CommandKind,
        accepted: impl Fn(&Self) -> bool,
    ) -> Result<(), ValidationError> {
        let identity = |c: &QueryCommand| {
            c.kind == kind
                && token(&c.actor)
                && c.id.as_deref().is_none_or(token)
                && c.idempotency_key.is_none()
        };
        require(
            self.work_id.is_none()
                && self.execution_id.is_none()
                && self.evidence_refs.len() <= 16
                && self.evidence_refs.iter().all(|s| s.chars().count() <= 240)
                && self.sources.as_ref().is_none_or(|sources| {
                    sources.len() <= 2000 && sources.iter().all(|s| token(&s.source))
                }),
            InvalidField,
        )?;
        match self.status {
            QueryStatus::Accepted => require(
                self.result.is_some()
                    && self.reason.is_none()
                    && self.command.as_ref().is_some_and(identity)
                    && accepted(self),
                InvalidField,
            ),
            QueryStatus::Error => require(
                self.result.is_none()
                    && self.as_of.is_none()
                    && self.sources.is_none()
                    && self.command.as_ref().is_none_or(identity)
                    && self.reason.as_ref().is_some_and(|r| {
                        !r.message.trim().is_empty() && r.message.chars().count() <= 240
                    }),
                InvalidField,
            ),
        }
    }
}

impl QueryEnvelope<ExportPage> {
    pub fn validate_export(&self) -> Result<(), ValidationError> {
        let watermark = self.result.as_ref().map(|p| p.snapshot_seq);
        self.validate_query(CommandKind::EvidenceExport, |e| {
            e.as_of.is_some() && watermark.is_none_or(|w| e.as_of == Some(w)) && e.sources.is_some()
        })
    }
}
impl QueryEnvelope<ArtifactResult> {
    pub fn validate_artifact_receipt(&self) -> Result<(), ValidationError> {
        self.validate_query(CommandKind::EvidenceArtifact, |e| {
            e.as_of.is_none() && e.sources.is_none()
        })?;
        if let Some(result) = &self.result {
            validate_descriptor(&result.descriptor)?;
            require(
                result.descriptor.availability == Availability::Available,
                ArtifactUnavailable,
            )?;
            require(
                result.bytes_written == result.descriptor.byte_length,
                ArtifactLength,
            )?;
        }
        Ok(())
    }
}

/// Whether a field key is present at all — an explicit `null` counts as
/// present. Used by `validate_omitted_snapshot_fields`, which must see
/// key presence before `Option` deserialization erases it.
fn field_present<'de, D: serde::Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    serde::de::IgnoredAny::deserialize(de).map(|_| true)
}

/// The frozen protocol requires artifact receipts and error envelopes to
/// omit `sources` and `as_of` entirely. An ordinary `Option` field cannot
/// distinguish an omitted key from an explicit `null`, so this checks raw
/// key presence without deserializing the whole payload again.
fn validate_omitted_snapshot_fields(raw: &[u8]) -> Result<(), ValidationError> {
    #[derive(Deserialize)]
    struct Presence {
        #[serde(default, deserialize_with = "field_present")]
        sources: bool,
        #[serde(default, deserialize_with = "field_present")]
        as_of: bool,
    }
    let presence: Presence = serde_json::from_slice(raw).map_err(|_| InvalidJson)?;
    require(!presence.sources && !presence.as_of, InvalidField)
}

/// Envelope-level decode: checks the raw `result` bytes and envelope shape
/// only. Page semantics need the request, so callers at the CLI boundary
/// should prefer `decode_and_validate_export`.
pub fn decode_export_envelope(raw: &[u8]) -> Result<QueryEnvelope<ExportPage>, ValidationError> {
    let wire: QueryEnvelope<&serde_json::value::RawValue> =
        serde_json::from_slice(raw).map_err(|_| InvalidJson)?;
    if wire.status == QueryStatus::Error {
        validate_omitted_snapshot_fields(raw)?;
    }
    let envelope = QueryEnvelope {
        schema_version: wire.schema_version,
        status: wire.status,
        command: wire.command,
        work_id: wire.work_id,
        execution_id: wire.execution_id,
        result: wire
            .result
            .map(|body| decode_page(body.get().as_bytes()))
            .transpose()?,
        reason: wire.reason,
        evidence_refs: wire.evidence_refs,
        sources: wire.sources,
        as_of: wire.as_of,
    };
    envelope.validate_export()?;
    Ok(envelope)
}

/// Decodes the export envelope and also semantically validates the page
/// against its request. This is the CLI-boundary entry point: it rejects a
/// page whose tokens, watermarks, ordering, records, or descriptors are
/// malformed even though the envelope itself decodes cleanly.
pub fn decode_and_validate_export(
    raw: &[u8],
    request: &ExportRequest,
) -> Result<QueryEnvelope<ExportPage>, ValidationError> {
    let envelope = decode_export_envelope(raw)?;
    if let Some(page) = &envelope.result {
        validate_page(request, page)?;
    }
    Ok(envelope)
}

pub fn decode_artifact_result(raw: &[u8]) -> Result<ArtifactResult, ValidationError> {
    #[derive(Deserialize)]
    struct Header {
        protocol_version: String,
    }
    let header: Header = serde_json::from_slice(raw).map_err(|_| InvalidJson)?;
    require(header.protocol_version == PROTOCOL, UnsupportedProtocol)?;
    serde_json::from_slice(raw).map_err(|_| InvalidJson)
}

pub fn decode_artifact_envelope(
    raw: &[u8],
) -> Result<QueryEnvelope<ArtifactResult>, ValidationError> {
    validate_omitted_snapshot_fields(raw)?;
    let wire: QueryEnvelope<&serde_json::value::RawValue> =
        serde_json::from_slice(raw).map_err(|_| InvalidJson)?;
    let envelope = QueryEnvelope {
        schema_version: wire.schema_version,
        status: wire.status,
        command: wire.command,
        work_id: wire.work_id,
        execution_id: wire.execution_id,
        result: wire
            .result
            .map(|body| decode_artifact_result(body.get().as_bytes()))
            .transpose()?,
        reason: wire.reason,
        evidence_refs: wire.evidence_refs,
        sources: wire.sources,
        as_of: wire.as_of,
    };
    envelope.validate_artifact_receipt()?;
    Ok(envelope)
}

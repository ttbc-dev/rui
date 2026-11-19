//! Sync boundary: normalize a verified wire batch into domain evidence.
//!
//! `normalize` consumes pages that already passed `validate_page_sequence`
//! and emits the domain graph (plan §6). It creates only relations the source
//! explicitly states; declared gaps are preserved as coverage and never
//! completed into edges.

use crate::model::*;
use crate::protocol::{
    self, ExportPage, Record, RecordBody, RecordData, Relation, ValidationError,
};
use std::collections::{BTreeMap, BTreeSet};

/// Revisions already held by the local store from earlier syncs. Delta
/// pages reference retained history that is not re-emitted; these entries
/// let endpoints resolve to previously stored nodes (plan §7) without
/// fabricating them.
#[derive(Debug, Default)]
pub struct StoredIndex {
    /// Revisions stored as domain nodes, keyed by (source_id, revision).
    pub nodes: BTreeMap<(String, String), NodeId>,
    /// Revisions the store holds that are not domain nodes (works,
    /// invocations, rounds, links) — existence checks only.
    pub non_nodes: BTreeSet<(String, String)>,
}

impl StoredIndex {
    /// `true` when the store's ledger already holds `(source_id,
    /// revision)`. `nodes` and `non_nodes` partition the stored ledger
    /// rows, so their union is exactly the stored ledger keys —
    /// redelivering one of them upserts a row that is already there.
    pub fn contains_record(&self, source_id: &str, revision: &str) -> bool {
        let key = (source_id.to_string(), revision.to_string());
        self.nodes.contains_key(&key) || self.non_nodes.contains(&key)
    }
}

/// A verified export batch plus the time it was fetched (`envelope.as_of`).
pub struct WireBatch<'a> {
    pub pages: &'a [ExportPage],
    pub fetched_at: Option<i64>,
    /// Revisions already in the local store; delta endpoints may resolve
    /// into them. `None` on a first sync.
    pub stored: Option<&'a StoredIndex>,
}

impl<'a> WireBatch<'a> {
    pub fn new(pages: &'a [ExportPage]) -> Self {
        Self {
            pages,
            fetched_at: None,
            stored: None,
        }
    }

    pub fn fetched_at(mut self, fetched_at: Option<i64>) -> Self {
        self.fetched_at = fetched_at;
        self
    }

    pub fn stored(mut self, index: &'a StoredIndex) -> Self {
        self.stored = Some(index);
        self
    }
}

#[derive(Debug)]
pub enum NormalizeError {
    EmptyBatch,
    /// Pages in one batch disagree on installation identity.
    InconsistentInstallation,
    InconsistentEpoch,
    InconsistentSnapshot,
    /// A record body failed the wire-level parse (the batch should already
    /// be validated, so this indicates the precondition was skipped).
    Wire(ValidationError),
    /// A source-asserted relation endpoint is neither emitted nor declared
    /// absent. Undeclared dangling references are invalid.
    DanglingEndpoint {
        record: SourceRevision,
        endpoint: SourceRevision,
    },
    /// The endpoint revision was emitted but does not map to a domain node
    /// (e.g. a link pointing at a work or review round where a finding is
    /// expected).
    NonNodeEndpoint {
        record: SourceRevision,
        endpoint: SourceRevision,
    },
    /// The endpoint resolves to a domain node of the wrong kind for this
    /// relation (e.g. a verification link emitted as targeting a finding).
    WrongKindEndpoint {
        record: SourceRevision,
        endpoint: SourceRevision,
    },
}

impl std::fmt::Display for NormalizeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyBatch => f.write_str("export batch contains no pages"),
            Self::InconsistentInstallation => f.write_str("pages disagree on installation_id"),
            Self::InconsistentEpoch => f.write_str("pages disagree on store_epoch"),
            Self::InconsistentSnapshot => f.write_str("pages disagree on snapshot identity"),
            Self::Wire(e) => write!(f, "record body failed wire parse: {e}"),
            Self::DanglingEndpoint { record, endpoint } => write!(
                f,
                "record {}/{} references undeclared dangling endpoint {}/{}",
                record.source_id, record.revision, endpoint.source_id, endpoint.revision
            ),
            Self::NonNodeEndpoint { record, endpoint } => write!(
                f,
                "record {}/{} endpoint {}/{} is emitted but not a domain node",
                record.source_id, record.revision, endpoint.source_id, endpoint.revision
            ),
            Self::WrongKindEndpoint { record, endpoint } => write!(
                f,
                "record {}/{} endpoint {}/{} is a node of the wrong kind for this relation",
                record.source_id, record.revision, endpoint.source_id, endpoint.revision
            ),
        }
    }
}

impl std::error::Error for NormalizeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Wire(e) => Some(e),
            _ => None,
        }
    }
}

type RecordKey = (String, String);

/// How an endpoint revision resolves inside the batch.
#[derive(Clone)]
enum Resolution {
    /// Emitted entity revision that maps to a domain node.
    Node(NodeId),
    /// Revision held by the local store as a domain node from an earlier
    /// sync — a valid edge endpoint whose kind is unknown locally.
    Stored(NodeId),
    /// Declared absent by a source gap — the edge stays out of the graph.
    CoveredByGap,
    /// Neither emitted nor declared: invalid.
    Dangling,
    /// Emitted but not a domain node kind (e.g. a round used as a link `to`).
    NotANode,
}

/// References embedded in an entity payload that normalize keeps as
/// provenance. Invocation/ReviewRound `execution` is excluded — it is the
/// fold container and is checked strictly (hard error on failure).
fn embedded_refs(entity: &protocol::EntityPayload) -> Vec<(&'static str, &protocol::RevisionRef)> {
    use protocol::EntityPayload as E;
    let mut out: Vec<(&'static str, &protocol::RevisionRef)> = Vec::new();
    match entity {
        E::Work {
            requirements,
            constraints,
            dispatch_source,
            ..
        } => {
            for r in requirements {
                out.push(("work.requirements", r));
            }
            for r in constraints {
                out.push(("work.constraints", r));
            }
            if let Some(r) = dispatch_source {
                out.push(("work.dispatch_source", r));
            }
        }
        E::Execution { work, outcome, .. } => {
            out.push(("execution.work", work));
            if let Some(o) = outcome {
                out.push(("execution.outcome", o));
            }
        }
        E::Invocation { .. } | E::ReviewRound { .. } | E::Verification { .. } => {}
        E::FindingOccurrence {
            round, invariants, ..
        } => {
            out.push(("finding.round", round));
            for i in invariants {
                out.push(("finding.invariants", i));
            }
        }
        E::RepairAttempt {
            execution, round, ..
        } => {
            out.push(("repair.execution", execution));
            if let Some(r) = round {
                out.push(("repair.round", r));
            }
        }
        E::Outcome { execution, .. } => out.push(("outcome.execution", execution)),
        E::Requirement {
            source_revision, ..
        }
        | E::Invariant {
            source_revision, ..
        } => {
            if let Some(r) = source_revision {
                out.push(("source_revision", r));
            }
        }
    }
    out
}

/// Which domain node payload a wire entity maps to, if any.
fn node_payload(body: &RecordBody) -> Option<NodeData> {
    let RecordData::Entity { entity } = &body.data else {
        return None;
    };
    let head = |h: &Option<String>| h.clone().map(Head);
    let rev = |r: &protocol::RevisionRef| SourceRevision {
        source_id: SourceId(r.source_id.clone()),
        revision: Revision(r.revision.clone()),
    };
    let prov = |p: &protocol::Provenance| match p {
        protocol::Provenance::Dispatch => Attribution::Dispatch,
        protocol::Provenance::Annotation => Attribution::Annotation,
    };
    Some(match entity {
        protocol::EntityPayload::Execution {
            execution_id,
            work,
            state,
            base_head,
            result_head,
            started_at,
            finished_at,
            ..
        } => NodeData::Run(RunData {
            work: rev(work),
            work_retracted: false,
            execution_id: execution_id.clone(),
            state: RunState::from(*state),
            base_head: head(base_head),
            result_head: head(result_head),
            started_at: started_at.clone(),
            finished_at: finished_at.clone(),
            invocations: Vec::new(),
            rounds: Vec::new(),
        }),
        protocol::EntityPayload::FindingOccurrence {
            occurrence_id,
            source_finding_key,
            round,
            reviewed_head,
            body: finding_body,
            disposition,
            category,
            invariants,
        } => NodeData::Finding(FindingData {
            occurrence_id: occurrence_id.clone(),
            source_finding_key: source_finding_key.clone(),
            round: rev(round),
            reviewed_head: head(reviewed_head),
            body: finding_body.clone(),
            status: match disposition {
                protocol::Disposition::Open => FindingStatus::Open,
                protocol::Disposition::Accepted => FindingStatus::Accepted,
                protocol::Disposition::Dismissed => FindingStatus::Dismissed,
                protocol::Disposition::Resolved => FindingStatus::Resolved,
                protocol::Disposition::Unknown => FindingStatus::Unknown,
            },
            category: category.clone(),
            invariants: invariants.iter().map(rev).collect(),
        }),
        protocol::EntityPayload::RepairAttempt {
            attempt_id,
            execution,
            round,
            target_head,
            result_head,
            state,
            sequence,
        } => NodeData::Remediation(RemediationData {
            attempt_id: attempt_id.clone(),
            execution: rev(execution),
            round: round.as_ref().map(rev),
            target_head: head(target_head),
            result_head: head(result_head),
            status: RemediationStatus::from(*state),
            sequence: *sequence,
        }),
        protocol::EntityPayload::Verification {
            check_id,
            name,
            tested_head,
            state,
            scope,
            exit_code,
        } => NodeData::Verification(VerificationData {
            check_id: check_id.clone(),
            name: name.clone(),
            tested_head: head(tested_head),
            status: VerificationStatus::from(*state),
            scope: match scope {
                protocol::VerificationScope::Targeted => VerificationScope::Targeted,
                protocol::VerificationScope::Workspace => VerificationScope::Workspace,
                protocol::VerificationScope::Integration => VerificationScope::Integration,
                protocol::VerificationScope::Unknown => VerificationScope::Unknown,
            },
            exit_code: *exit_code,
        }),
        protocol::EntityPayload::Outcome {
            outcome_id,
            execution,
            scope,
            state,
            head: outcome_head,
        } => NodeData::Outcome(OutcomeData {
            outcome_id: outcome_id.clone(),
            execution: rev(execution),
            scope: match scope {
                protocol::OutcomeScope::Execution => OutcomeScope::Execution,
                protocol::OutcomeScope::Review => OutcomeScope::Review,
                protocol::OutcomeScope::Publication => OutcomeScope::Publication,
            },
            status: OutcomeStatus::from(*state),
            head: head(outcome_head),
        }),
        protocol::EntityPayload::Requirement {
            requirement_id,
            text,
            category,
            provenance,
            source_revision,
        } => NodeData::Requirement(RequirementData {
            requirement_id: requirement_id.clone(),
            text: text.clone(),
            category: category.clone(),
            provenance: prov(provenance),
            source_revision: source_revision.as_ref().map(rev),
        }),
        protocol::EntityPayload::Invariant {
            invariant_id,
            text,
            category,
            provenance,
            source_revision,
        } => NodeData::Invariant(InvariantData {
            invariant_id: invariant_id.clone(),
            text: text.clone(),
            category: category.clone(),
            provenance: prov(provenance),
            source_revision: source_revision.as_ref().map(rev),
        }),
        // Work collapses to Run.work; Invocation and ReviewRound fold into
        // the run they belong to (an invocation is not an independent run).
        protocol::EntityPayload::Work { .. }
        | protocol::EntityPayload::Invocation { .. }
        | protocol::EntityPayload::ReviewRound { .. } => return None,
    })
}

fn provenance(
    installation: &str,
    epoch: &str,
    record: &Record,
    body: &RecordBody,
    fetched_at: Option<i64>,
) -> Provenance {
    let assertion = match &body.assertion {
        protocol::Assertion::Observed => Assertion::Observed,
        protocol::Assertion::SourceClaim => Assertion::SourceClaim,
        protocol::Assertion::HumanInference {
            author,
            tool,
            version,
            rationale,
        } => Assertion::HumanInference {
            author: author.clone(),
            tool: tool.clone(),
            version: version.clone(),
            rationale: rationale.clone(),
        },
        protocol::Assertion::ModelInterpretation {
            author,
            tool,
            version,
            rationale,
        } => Assertion::ModelInterpretation {
            author: author.clone(),
            tool: tool.clone(),
            version: version.clone(),
            rationale: rationale.clone(),
        },
    };
    Provenance {
        identity: SourceIdentity {
            installation: InstallationId(installation.into()),
            epoch: StoreEpoch(epoch.into()),
            source_id: SourceId(record.source_id.clone()),
            revision: Revision(record.revision.clone()),
            revision_seq: record.revision_seq,
        },
        body_sha256: Digest(record.body_sha256.clone()),
        source_seq: record.change_seq,
        assertion,
        source_refs: body
            .source_refs
            .iter()
            .map(|r| SourceReference {
                artifact_id: r.artifact_id.clone(),
                sha256: Digest(r.sha256.clone()),
                locator: match &r.locator {
                    protocol::Locator::JsonPointer { pointer } => {
                        Locator::JsonPointer(pointer.clone())
                    }
                    protocol::Locator::ByteRange { start, end } => Locator::ByteRange {
                        start: *start,
                        end: *end,
                    },
                },
            })
            .collect(),
        fetched_at,
        mapping_version: MAPPING_VERSION,
    }
}

fn source_revision(r: &protocol::RevisionRef) -> SourceRevision {
    SourceRevision {
        source_id: SourceId(r.source_id.clone()),
        revision: Revision(r.revision.clone()),
    }
}

/// Normalize a verified wire batch into domain nodes, edges and coverage.
///
/// `batch.pages` must have passed `validate_page_sequence` and share one
/// snapshot. Endpoint revisions resolve against the whole batch plus
/// `batch.stored` (revisions held by the local store from earlier syncs —
/// required for delta pages, plan §7). Endpoints that resolve only through
/// a declared gap produce no edge, undeclared dangling endpoints are
/// rejected, emitted-but-non-node endpoints or containers are rejected as
/// `NonNodeEndpoint`, and endpoints resolving to a node of the wrong kind
/// for the relation are rejected as `WrongKindEndpoint`.
pub fn normalize(batch: &WireBatch) -> Result<EvidenceBatch, NormalizeError> {
    let first = batch.pages.first().ok_or(NormalizeError::EmptyBatch)?;
    for page in batch.pages {
        if page.installation_id != first.installation_id {
            return Err(NormalizeError::InconsistentInstallation);
        }
        if page.store_epoch != first.store_epoch {
            return Err(NormalizeError::InconsistentEpoch);
        }
        if page.snapshot_id != first.snapshot_id || page.snapshot_seq != first.snapshot_seq {
            return Err(NormalizeError::InconsistentSnapshot);
        }
    }
    let installation = first.installation_id.as_str();
    let epoch = first.store_epoch.as_str();

    // Parse every record body once, keyed by (source_id, revision).
    let mut bodies: BTreeMap<RecordKey, (&Record, RecordBody)> = BTreeMap::new();
    for page in batch.pages {
        for record in &page.entities {
            let body = protocol::parse_record(record, protocol::RecordKind::Entity)
                .map_err(NormalizeError::Wire)?;
            bodies.insert(
                (record.source_id.clone(), record.revision.clone()),
                (record, body),
            );
        }
        for record in &page.links {
            let body = protocol::parse_record(record, protocol::RecordKind::Link)
                .map_err(NormalizeError::Wire)?;
            bodies.insert(
                (record.source_id.clone(), record.revision.clone()),
                (record, body),
            );
        }
    }

    // Declared gaps: coverage entries plus the set of revisions a link
    // endpoint may resolve through.
    let mut coverage: Vec<Coverage> = Vec::new();
    let mut declared: BTreeSet<RecordKey> = BTreeSet::new();
    for page in batch.pages {
        for gap in &page.gaps {
            let scope = match &gap.scope {
                protocol::GapScope::Revision { record } => {
                    declared.insert((record.source_id.clone(), record.revision.clone()));
                    CoverageScope::Revision {
                        source_id: SourceId(record.source_id.clone()),
                        revision: Revision(record.revision.clone()),
                    }
                }
                protocol::GapScope::Artifact {
                    artifact_id,
                    sha256,
                } => CoverageScope::Artifact {
                    artifact_id: artifact_id.clone(),
                    sha256: Digest(sha256.clone()),
                },
                protocol::GapScope::History { before_seq } => CoverageScope::History {
                    before_seq: *before_seq,
                },
            };
            let code = match gap.code {
                protocol::GapCode::NotRecorded => CoverageCode::NotRecorded,
                protocol::GapCode::NotYetObserved => CoverageCode::NotYetObserved,
                protocol::GapCode::RetentionExpired => CoverageCode::RetentionExpired,
                protocol::GapCode::SourceUnavailable => CoverageCode::SourceUnavailable,
            };
            let class = match gap.evidence_class {
                protocol::EvidenceClass::Body => EvidenceClass::Body,
                protocol::EvidenceClass::Relation => EvidenceClass::Relation,
                protocol::EvidenceClass::Artifact => EvidenceClass::Artifact,
                protocol::EvidenceClass::History => EvidenceClass::History,
                protocol::EvidenceClass::Intent => EvidenceClass::Intent,
            };
            coverage.push(Coverage {
                class,
                code,
                scope,
                reason: gap.reason.clone(),
            });
        }
    }

    // Descriptor-declared absences commit as Artifact coverage even when
    // the page carries no matching Artifact gap (source-contract.md:105,
    // RM-9): the descriptor names an artifact the source will not supply.
    // Only a declaration becomes coverage — an `available` descriptor's
    // fetch failure stays a Class A error in P3, and an artifact with
    // neither descriptor nor gap stays unknown. A declared Artifact gap
    // for the same `(artifact_id, sha256)` already carries the fact, so no
    // second competing row is synthesized. Wire validation requires
    // repeated descriptors to be identical, so the identity pair is the
    // dedupe key.
    let declared_artifacts: BTreeSet<(&str, &str)> = batch
        .pages
        .iter()
        .flat_map(|page| page.gaps.iter())
        .filter_map(|gap| match &gap.scope {
            protocol::GapScope::Artifact {
                artifact_id,
                sha256,
            } => Some((artifact_id.as_str(), sha256.as_str())),
            _ => None,
        })
        .collect();
    let mut seen_descriptors: BTreeSet<(&str, &str)> = BTreeSet::new();
    for page in batch.pages {
        for descriptor in &page.artifacts {
            let availability = match descriptor.availability {
                protocol::Availability::Available => continue,
                protocol::Availability::Unavailable => {
                    (CoverageCode::SourceUnavailable, "unavailable")
                }
                protocol::Availability::RetentionExpired => {
                    (CoverageCode::RetentionExpired, "retention_expired")
                }
            };
            let identity = (descriptor.artifact_id.as_str(), descriptor.sha256.as_str());
            if !seen_descriptors.insert(identity) || declared_artifacts.contains(&identity) {
                continue;
            }
            coverage.push(Coverage {
                class: EvidenceClass::Artifact,
                code: availability.0,
                scope: CoverageScope::Artifact {
                    artifact_id: descriptor.artifact_id.clone(),
                    sha256: Digest(descriptor.sha256.clone()),
                },
                reason: format!(
                    "artifact {} declared {} by the source",
                    descriptor.artifact_id, availability.1
                ),
            });
        }
    }

    let identity = |record: &Record| SourceIdentity {
        installation: InstallationId(installation.into()),
        epoch: StoreEpoch(epoch.into()),
        source_id: SourceId(record.source_id.clone()),
        revision: Revision(record.revision.clone()),
        revision_seq: record.revision_seq,
    };

    let entity_at = |r: &protocol::RevisionRef| -> Option<&RecordBody> {
        bodies
            .get(&(r.source_id.clone(), r.revision.clone()))
            .map(|(_, b)| b)
    };

    // Which domain node kind a wire entity type maps to; a tombstone of a
    // non-node type retires a folded attribute instead of a node (work,
    // invocations and rounds fold into runs). Kept exhaustive so a new
    // EntityType variant is a compile error here.
    let node_kind_of = |t: &protocol::EntityType| -> Option<NodeKind> {
        Some(match t {
            protocol::EntityType::Execution => NodeKind::Run,
            protocol::EntityType::FindingOccurrence => NodeKind::Finding,
            protocol::EntityType::RepairAttempt => NodeKind::Remediation,
            protocol::EntityType::Verification => NodeKind::Verification,
            protocol::EntityType::Outcome => NodeKind::Outcome,
            protocol::EntityType::Requirement => NodeKind::Requirement,
            protocol::EntityType::Invariant => NodeKind::Invariant,
            protocol::EntityType::Work
            | protocol::EntityType::Invocation
            | protocol::EntityType::ReviewRound => return None,
        })
    };

    // Pass 1: entities → nodes; collect run attachments declared by entity
    // fields (invocation.execution, round.execution). `node_ids` records
    // exactly which source revisions produced a node so endpoint resolution
    // below can never disagree with the emitted graph.
    let mut nodes: Vec<Node> = Vec::new();
    let mut node_ids: BTreeMap<RecordKey, NodeId> = BTreeMap::new();
    let mut invocations: Vec<(SourceRevision, protocol::RevisionRef, InvocationData)> = Vec::new();
    let mut rounds: Vec<(SourceRevision, protocol::RevisionRef, u64)> = Vec::new();
    // Tombstones of non-node records: they retire a folded attribute
    // (run.work / run.invocations / run.rounds), not a domain node.
    let mut container_retractions: Vec<(String, String, protocol::EntityType, String)> = Vec::new();
    for page in batch.pages {
        for record in &page.entities {
            let (_, body) = &bodies[&(record.source_id.clone(), record.revision.clone())];
            let prov = provenance(installation, epoch, record, body, batch.fetched_at);
            let self_rev = || SourceRevision {
                source_id: SourceId(record.source_id.clone()),
                revision: Revision(record.revision.clone()),
            };
            // Embedded payload references are provenance, not edges —
            // but a reference outside the batch, the store and declared
            // gaps is recorded so an unverifiable attribute never goes
            // silently unchecked.
            if let RecordData::Entity { entity } = &body.data {
                for (field, r) in embedded_refs(entity) {
                    let key = (r.source_id.clone(), r.revision.clone());
                    let stored = batch
                        .stored
                        .is_some_and(|s| s.nodes.contains_key(&key) || s.non_nodes.contains(&key));
                    if !bodies.contains_key(&key) && !declared.contains(&key) && !stored {
                        coverage.push(Coverage {
                            class: EvidenceClass::Relation,
                            code: CoverageCode::UnplaceableRelation,
                            scope: CoverageScope::Revision {
                                source_id: SourceId(record.source_id.clone()),
                                revision: Revision(record.revision.clone()),
                            },
                            reason: format!(
                                "{field} references {}/{} which is outside the exported history.",
                                r.source_id, r.revision
                            ),
                        });
                    }
                }
            }
            let data = match &body.data {
                RecordData::Entity { entity } => match entity {
                    protocol::EntityPayload::Invocation {
                        execution,
                        process_attempt_id,
                        state,
                        ..
                    } => {
                        invocations.push((
                            self_rev(),
                            execution.clone(),
                            InvocationData {
                                source: self_rev(),
                                revision_seq: record.revision_seq,
                                process_attempt_id: process_attempt_id.clone(),
                                state: InvocationState::from(*state),
                                retracted: false,
                            },
                        ));
                        continue;
                    }
                    protocol::EntityPayload::ReviewRound { execution, .. } => {
                        rounds.push((self_rev(), execution.clone(), record.revision_seq));
                        continue;
                    }
                    protocol::EntityPayload::Work { .. } => continue,
                    _ => match node_payload(body) {
                        Some(d) => d,
                        None => continue,
                    },
                },
                RecordData::EntityTombstone {
                    entity_type,
                    reason,
                } => match node_kind_of(entity_type) {
                    Some(of) => NodeData::Retracted {
                        of,
                        reason: reason.clone(),
                    },
                    None => {
                        container_retractions.push((
                            record.source_id.clone(),
                            record.revision.clone(),
                            *entity_type,
                            reason.clone(),
                        ));
                        continue;
                    }
                },
                _ => continue, // link data (never present in the entities array)
            };
            let id = identity(record).node_id();
            node_ids.insert(
                (record.source_id.clone(), record.revision.clone()),
                id.clone(),
            );
            nodes.push(Node {
                id,
                provenance: prov,
                data,
            });
        }
    }

    // Resolve a revision ref exactly as pass 1 or an earlier sync recorded
    // it: emitted node revisions (including retracted ones) resolve;
    // stored node revisions resolve; emitted/stored non-node records
    // report NonNode; declared gaps cover; anything else dangles.
    let resolve = |r: &protocol::RevisionRef| -> Resolution {
        let key = (r.source_id.clone(), r.revision.clone());
        if let Some(id) = node_ids.get(&key) {
            return Resolution::Node(id.clone());
        }
        if bodies.contains_key(&key) {
            return Resolution::NotANode;
        }
        if let Some(stored) = batch.stored {
            if let Some(id) = stored.nodes.get(&key) {
                return Resolution::Stored(id.clone());
            }
            if stored.non_nodes.contains(&key) {
                return Resolution::NotANode;
            }
        }
        if declared.contains(&key) {
            Resolution::CoveredByGap
        } else {
            Resolution::Dangling
        }
    };
    // Existence for endpoints that need not be nodes: emitted, declared
    // absent, or already held by the store.
    let stored_has = |key: &RecordKey| -> bool {
        batch
            .stored
            .is_some_and(|s| s.nodes.contains_key(key) || s.non_nodes.contains(key))
    };

    // Apply non-node tombstones to folded attributes: a run keeps its
    // work reference but flags it retracted when the source retired the
    // work record.
    for node in &mut nodes {
        if let NodeData::Run(run) = &mut node.data
            && container_retractions.iter().any(|(s, _, t, _)| {
                *t == protocol::EntityType::Work && s == run.work.source_id.as_str()
            })
        {
            run.work_retracted = true;
        }
    }

    // Fold invocations and rounds into their run. A container outside the
    // exported history is coverage, never a fabricated edge; a container
    // that resolves to a non-node is invalid, same as for link endpoints.
    let is_retracted = |sid: &SourceId, t: protocol::EntityType| -> bool {
        container_retractions
            .iter()
            .any(|(s, _, ty, _)| *ty == t && s == sid.as_str())
    };
    for (iref, exec_ref, mut invocation) in invocations {
        invocation.retracted = is_retracted(&iref.source_id, protocol::EntityType::Invocation);
        match resolve(&exec_ref) {
            Resolution::Node(run_id) => {
                match nodes.iter_mut().find(|n| n.id == run_id) {
                    Some(Node {
                        data: NodeData::Run(run),
                        ..
                    }) => run.invocations.push(invocation),
                    // Resolved to a node of a different kind (e.g. a
                    // retracted execution revision): coverage, never a
                    // silent drop.
                    _ => coverage.push(Coverage {
                        class: EvidenceClass::Relation,
                        code: CoverageCode::UnplaceableRelation,
                        scope: CoverageScope::Revision {
                            source_id: iref.source_id,
                            revision: iref.revision,
                        },
                        reason: "Invocation's execution is not a run node.".into(),
                    }),
                }
            }
            // The container lives in stored history; the run node is not
            // in this batch, so the attachment cannot be written here.
            Resolution::Stored(_) => coverage.push(Coverage {
                class: EvidenceClass::Relation,
                code: CoverageCode::UnplaceableRelation,
                scope: CoverageScope::Revision {
                    source_id: iref.source_id,
                    revision: iref.revision,
                },
                reason: "Invocation's execution is in stored history.".into(),
            }),
            Resolution::CoveredByGap => coverage.push(Coverage {
                class: EvidenceClass::Relation,
                code: CoverageCode::UnplaceableRelation,
                scope: CoverageScope::Revision {
                    source_id: iref.source_id,
                    revision: iref.revision,
                },
                reason: "Invocation's execution is outside the exported history.".into(),
            }),
            Resolution::NotANode => {
                return Err(NormalizeError::NonNodeEndpoint {
                    record: iref,
                    endpoint: source_revision(&exec_ref),
                });
            }
            Resolution::Dangling => {
                return Err(NormalizeError::DanglingEndpoint {
                    record: iref,
                    endpoint: source_revision(&exec_ref),
                });
            }
        }
    }
    for (rref, exec_ref, revision_seq) in rounds {
        let retracted = is_retracted(&rref.source_id, protocol::EntityType::ReviewRound);
        match resolve(&exec_ref) {
            Resolution::Node(run_id) => {
                match nodes.iter_mut().find(|n| n.id == run_id) {
                    Some(Node {
                        data: NodeData::Run(run),
                        ..
                    }) => run.rounds.push(RoundRef {
                        source: rref,
                        revision_seq,
                        retracted,
                    }),
                    // Resolved to a node of a different kind (e.g. a
                    // retracted execution revision): coverage, never a
                    // silent drop.
                    _ => coverage.push(Coverage {
                        class: EvidenceClass::Relation,
                        code: CoverageCode::UnplaceableRelation,
                        scope: CoverageScope::Revision {
                            source_id: rref.source_id,
                            revision: rref.revision,
                        },
                        reason: "Review round's execution is not a run node.".into(),
                    }),
                }
            }
            // The container lives in stored history; the run node is not
            // in this batch, so the attachment cannot be written here.
            Resolution::Stored(_) => coverage.push(Coverage {
                class: EvidenceClass::Relation,
                code: CoverageCode::UnplaceableRelation,
                scope: CoverageScope::Revision {
                    source_id: rref.source_id,
                    revision: rref.revision,
                },
                reason: "Review round's execution is in stored history.".into(),
            }),
            Resolution::CoveredByGap => coverage.push(Coverage {
                class: EvidenceClass::Relation,
                code: CoverageCode::UnplaceableRelation,
                scope: CoverageScope::Revision {
                    source_id: rref.source_id,
                    revision: rref.revision,
                },
                reason: "Review round's execution is outside the exported history.".into(),
            }),
            Resolution::NotANode => {
                return Err(NormalizeError::NonNodeEndpoint {
                    record: rref,
                    endpoint: source_revision(&exec_ref),
                });
            }
            Resolution::Dangling => {
                return Err(NormalizeError::DanglingEndpoint {
                    record: rref,
                    endpoint: source_revision(&exec_ref),
                });
            }
        }
    }

    // A non-node tombstone that marked nothing (no folded attribute in
    // this batch) is still recorded — never silently dropped.
    for (sid, rev, ty, reason) in &container_retractions {
        let applied = nodes.iter().any(|n| match &n.data {
            NodeData::Run(run) => match ty {
                protocol::EntityType::Invocation => run
                    .invocations
                    .iter()
                    .any(|i| i.retracted && i.source.source_id.as_str() == sid),
                protocol::EntityType::ReviewRound => run
                    .rounds
                    .iter()
                    .any(|r| r.retracted && r.source.source_id.as_str() == sid),
                protocol::EntityType::Work => {
                    run.work_retracted && run.work.source_id.as_str() == sid
                }
                _ => false,
            },
            _ => false,
        });
        if !applied {
            coverage.push(Coverage {
                class: EvidenceClass::Relation,
                code: CoverageCode::UnplaceableRelation,
                scope: CoverageScope::Revision {
                    source_id: SourceId(sid.clone()),
                    revision: Revision(rev.clone()),
                },
                reason: format!(
                    "Tombstone of a folded record has nothing to retire in this batch: {reason}"
                ),
            });
        }
    }

    // Runs by work revision, for Work→Run edge derivation.
    let mut runs_by_work: BTreeMap<RecordKey, Vec<NodeId>> = BTreeMap::new();
    for node in &nodes {
        if let NodeData::Run(run) = &node.data {
            runs_by_work
                .entry((
                    run.work.source_id.as_str().to_owned(),
                    run.work.revision.as_str().to_owned(),
                ))
                .or_default()
                .push(node.id.clone());
        }
    }

    // The kind of a locally emitted node — including retracted ones,
    // which carry their original kind. Stored nodes return `None`.
    let local_kind = |id: &NodeId| -> Option<NodeKind> {
        nodes
            .iter()
            .find(|n| n.id == *id)
            .and_then(|n| n.data.kind())
    };

    // Pass 2: links → edges. `emit` resolves both endpoints; a gap-covered
    // endpoint keeps the edge out of the graph (its declared gap is already
    // coverage) and an undeclared dangling endpoint is an error.
    let mut edges: Vec<Edge> = Vec::new();
    let unplaceable =
        |coverage: &mut Vec<Coverage>, prov: &Provenance, code: CoverageCode, reason: &str| {
            coverage.push(Coverage {
                class: EvidenceClass::Relation,
                code,
                scope: CoverageScope::Revision {
                    source_id: prov.identity.source_id.clone(),
                    revision: prov.identity.revision.clone(),
                },
                reason: reason.into(),
            });
        };
    let emit = |edges: &mut Vec<Edge>,
                prov: Provenance,
                kind: EdgeKind,
                from_ref: &protocol::RevisionRef,
                to_ref: &protocol::RevisionRef,
                from: Resolution,
                to: Resolution,
                state: EdgeState|
     -> Result<(), NormalizeError> {
        let link_rev = || SourceRevision {
            source_id: prov.identity.source_id.clone(),
            revision: prov.identity.revision.clone(),
        };
        // Invalid endpoints are checked before gap coverage: a declared gap
        // on one side must not mask an undeclared dangling endpoint on the
        // other.
        let (from, to) = match (from, to) {
            (Resolution::Dangling, _) => {
                return Err(NormalizeError::DanglingEndpoint {
                    record: link_rev(),
                    endpoint: source_revision(from_ref),
                });
            }
            (_, Resolution::Dangling) => {
                return Err(NormalizeError::DanglingEndpoint {
                    record: link_rev(),
                    endpoint: source_revision(to_ref),
                });
            }
            (Resolution::NotANode, _) => {
                return Err(NormalizeError::NonNodeEndpoint {
                    record: link_rev(),
                    endpoint: source_revision(from_ref),
                });
            }
            (_, Resolution::NotANode) => {
                return Err(NormalizeError::NonNodeEndpoint {
                    record: link_rev(),
                    endpoint: source_revision(to_ref),
                });
            }
            (Resolution::CoveredByGap, _) | (_, Resolution::CoveredByGap) => return Ok(()),
            (
                Resolution::Node(f) | Resolution::Stored(f),
                Resolution::Node(t) | Resolution::Stored(t),
            ) => (f, t),
        };
        // Enforce the closed edge set's endpoint kinds against locally
        // emitted nodes — including retracted ones, which carry their
        // original kind. Nodes resolved from stored history have no
        // locally known kind and are accepted for any relation.
        let expected = kind.expected_endpoints();
        let from_kind = local_kind(&from);
        let to_kind = local_kind(&to);
        let matches = expected
            .iter()
            .any(|(f, t)| from_kind.is_none_or(|k| k == *f) && to_kind.is_none_or(|k| k == *t));
        if !matches {
            let endpoint = if from_kind.is_some_and(|k| expected.iter().all(|(f, _)| k != *f)) {
                from_ref
            } else {
                to_ref
            };
            return Err(NormalizeError::WrongKindEndpoint {
                record: link_rev(),
                endpoint: source_revision(endpoint),
            });
        }
        let id = prov.identity.edge_id(kind, &from, &to);
        edges.push(Edge {
            id,
            provenance: prov,
            kind,
            from,
            to,
            state,
        });
        Ok(())
    };

    for page in batch.pages {
        for record in &page.links {
            let (_, body) = &bodies[&(record.source_id.clone(), record.revision.clone())];
            let prov = provenance(installation, epoch, record, body, batch.fetched_at);
            let (relation, from, to, state) = match &body.data {
                RecordData::Link { relation, from, to } => {
                    (*relation, from, to, EdgeState::Asserted)
                }
                RecordData::LinkTombstone {
                    relation,
                    from,
                    to,
                    reason,
                } => (
                    *relation,
                    from,
                    to,
                    EdgeState::Retracted {
                        reason: reason.clone(),
                    },
                ),
                _ => continue, // links array never carries entity data
            };
            // Resolve the containing run for round-scoped relations: a
            // round resolves through its execution field, anything else
            // resolves directly. Returns the resolution plus the ref that
            // was actually resolved, so errors name the real endpoint.
            let container_run = |r: &protocol::RevisionRef| -> (Resolution, protocol::RevisionRef) {
                let resolved = match entity_at(r) {
                    Some(b) => match &b.data {
                        RecordData::Entity {
                            entity: protocol::EntityPayload::ReviewRound { execution, .. },
                        } => execution,
                        _ => r,
                    },
                    None => r,
                };
                (resolve(resolved), resolved.clone())
            };
            // Containment/grouping relations emit no edge, but their
            // endpoints still must exist in the batch or be declared absent.
            let exists = |r: &protocol::RevisionRef| -> Result<(), NormalizeError> {
                let key = (r.source_id.clone(), r.revision.clone());
                if bodies.contains_key(&key) || declared.contains(&key) || stored_has(&key) {
                    Ok(())
                } else {
                    Err(NormalizeError::DanglingEndpoint {
                        record: SourceRevision {
                            source_id: prov.identity.source_id.clone(),
                            revision: prov.identity.revision.clone(),
                        },
                        endpoint: source_revision(r),
                    })
                }
            };
            match relation {
                // Grouping/containment folded into run attributes or the
                // run's work key — no domain edge.
                Relation::WorkHasExecution
                | Relation::ExecutionHasInvocation
                | Relation::ExecutionHasRound => {
                    exists(from)?;
                    exists(to)?;
                }
                Relation::WorkHasRequirement | Relation::WorkHasInvariant => {
                    let kind = if relation == Relation::WorkHasRequirement {
                        EdgeKind::Addresses
                    } else {
                        EdgeKind::MustPreserve
                    };
                    let work_key = (from.source_id.clone(), from.revision.clone());
                    if !bodies.contains_key(&work_key)
                        && !declared.contains(&work_key)
                        && !stored_has(&work_key)
                    {
                        return Err(NormalizeError::DanglingEndpoint {
                            record: SourceRevision {
                                source_id: prov.identity.source_id.clone(),
                                revision: prov.identity.revision.clone(),
                            },
                            endpoint: source_revision(from),
                        });
                    }
                    // The `to` endpoint is validated independently of run
                    // fan-out: empty runs or a gap-only work must not mask
                    // a dangling, non-node or wrong-kind endpoint.
                    let to_res = resolve(to);
                    match &to_res {
                        Resolution::Dangling => {
                            return Err(NormalizeError::DanglingEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(to),
                            });
                        }
                        Resolution::NotANode => {
                            return Err(NormalizeError::NonNodeEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(to),
                            });
                        }
                        Resolution::Node(id) => {
                            let expected = if relation == Relation::WorkHasRequirement {
                                NodeKind::Requirement
                            } else {
                                NodeKind::Invariant
                            };
                            if local_kind(id).is_some_and(|k| k != expected) {
                                return Err(NormalizeError::WrongKindEndpoint {
                                    record: SourceRevision {
                                        source_id: prov.identity.source_id.clone(),
                                        revision: prov.identity.revision.clone(),
                                    },
                                    endpoint: source_revision(to),
                                });
                            }
                        }
                        _ => {}
                    }
                    // Fan out to every run of that work — including a
                    // work revision that lives in stored history while
                    // this batch carries its new executions.
                    let runs = runs_by_work.get(&work_key).cloned().unwrap_or_default();
                    let placeable = if bodies.contains_key(&work_key) {
                        // An emitted `from` that is not a work revision
                        // cannot place the relation; a work revision only
                        // declared absent keeps it out of the graph.
                        let is_work = matches!(
                            entity_at(from).map(|b| &b.data),
                            Some(RecordData::Entity {
                                entity: protocol::EntityPayload::Work { .. }
                            }) | Some(RecordData::EntityTombstone {
                                entity_type: protocol::EntityType::Work,
                                ..
                            })
                        );
                        if !is_work {
                            unplaceable(
                                &mut coverage,
                                &prov,
                                CoverageCode::UnplaceableRelation,
                                "The relation's from is not a work revision.",
                            );
                            false
                        } else if runs.is_empty() {
                            unplaceable(
                                &mut coverage,
                                &prov,
                                CoverageCode::UnplaceableRelation,
                                "The relation's work has no execution in the exported history.",
                            );
                            false
                        } else {
                            true
                        }
                    } else if stored_has(&work_key) {
                        if runs.is_empty() {
                            // The work is held by the store and this
                            // batch carries no run that places it.
                            unplaceable(
                                &mut coverage,
                                &prov,
                                CoverageCode::UnplaceableRelation,
                                "The relation's work is in stored history.",
                            );
                            false
                        } else {
                            true
                        }
                    } else {
                        false
                    };
                    for run in runs {
                        if placeable {
                            emit(
                                &mut edges,
                                prov.clone(),
                                kind,
                                from,
                                to,
                                Resolution::Node(run),
                                to_res.clone(),
                                state.clone(),
                            )?;
                        }
                    }
                }
                Relation::RoundHasFinding | Relation::RoundHasRepair => {
                    // When the container resolution fails, report the ref
                    // that actually failed (the round's execution), not the
                    // round itself.
                    let (run, resolved_ref) = container_run(from);
                    let kind = if relation == Relation::RoundHasFinding {
                        EdgeKind::HasFinding
                    } else {
                        EdgeKind::HasRemediation
                    };
                    // A round revision held only by the store has no body
                    // here to resolve its execution through. The `to`
                    // endpoint is still fully validated before the link
                    // is recorded as unplaceable coverage.
                    if matches!(run, Resolution::NotANode)
                        && batch.stored.is_some_and(|s| {
                            s.non_nodes
                                .contains(&(from.source_id.clone(), from.revision.clone()))
                        })
                    {
                        match resolve(to) {
                            Resolution::Dangling => {
                                return Err(NormalizeError::DanglingEndpoint {
                                    record: SourceRevision {
                                        source_id: prov.identity.source_id.clone(),
                                        revision: prov.identity.revision.clone(),
                                    },
                                    endpoint: source_revision(to),
                                });
                            }
                            Resolution::NotANode => {
                                return Err(NormalizeError::NonNodeEndpoint {
                                    record: SourceRevision {
                                        source_id: prov.identity.source_id.clone(),
                                        revision: prov.identity.revision.clone(),
                                    },
                                    endpoint: source_revision(to),
                                });
                            }
                            Resolution::Node(id) => {
                                let expected = if relation == Relation::RoundHasFinding {
                                    NodeKind::Finding
                                } else {
                                    NodeKind::Remediation
                                };
                                if local_kind(&id).is_some_and(|k| k != expected) {
                                    return Err(NormalizeError::WrongKindEndpoint {
                                        record: SourceRevision {
                                            source_id: prov.identity.source_id.clone(),
                                            revision: prov.identity.revision.clone(),
                                        },
                                        endpoint: source_revision(to),
                                    });
                                }
                            }
                            _ => {}
                        }
                        unplaceable(
                            &mut coverage,
                            &prov,
                            CoverageCode::UnplaceableRelation,
                            "The relation's round container is in stored history.",
                        );
                        continue;
                    }
                    match &run {
                        Resolution::Dangling => {
                            return Err(NormalizeError::DanglingEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(&resolved_ref),
                            });
                        }
                        Resolution::NotANode => {
                            return Err(NormalizeError::NonNodeEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(&resolved_ref),
                            });
                        }
                        _ => {}
                    }
                    emit(
                        &mut edges,
                        prov,
                        kind,
                        &resolved_ref,
                        to,
                        run,
                        resolve(to),
                        state,
                    )?;
                }
                Relation::ExecutionHasRepair => {
                    emit(
                        &mut edges,
                        prov,
                        EdgeKind::HasRemediation,
                        from,
                        to,
                        resolve(from),
                        resolve(to),
                        state,
                    )?;
                }
                Relation::FindingViolatesInvariant => {
                    emit(
                        &mut edges,
                        prov,
                        EdgeKind::Violates,
                        from,
                        to,
                        resolve(from),
                        resolve(to),
                        state,
                    )?;
                }
                Relation::RepairAddressesFinding => {
                    emit(
                        &mut edges,
                        prov,
                        EdgeKind::Addresses,
                        from,
                        to,
                        resolve(from),
                        resolve(to),
                        state,
                    )?;
                }
                Relation::ExecutionHasOutcome => {
                    emit(
                        &mut edges,
                        prov,
                        EdgeKind::ResultedIn,
                        from,
                        to,
                        resolve(from),
                        resolve(to),
                        state,
                    )?;
                }
                Relation::VerificationTestsRepair => {
                    // Endpoint resolution precedes the head-binding check:
                    // an undeclared dangling endpoint is invalid, not merely
                    // an unconfirmed binding.
                    let from_res = resolve(from);
                    let to_res = resolve(to);
                    match (&from_res, &to_res) {
                        (Resolution::Dangling, _) => {
                            return Err(NormalizeError::DanglingEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(from),
                            });
                        }
                        (_, Resolution::Dangling) => {
                            return Err(NormalizeError::DanglingEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(to),
                            });
                        }
                        (Resolution::NotANode, _) => {
                            return Err(NormalizeError::NonNodeEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(from),
                            });
                        }
                        (_, Resolution::NotANode) => {
                            return Err(NormalizeError::NonNodeEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(to),
                            });
                        }
                        (Resolution::CoveredByGap, _) | (_, Resolution::CoveredByGap) => {
                            continue;
                        }
                        (
                            Resolution::Node(_) | Resolution::Stored(_),
                            Resolution::Node(_) | Resolution::Stored(_),
                        ) => {}
                    }
                    // Endpoint kind precedes the head-binding check: a
                    // resolved node of the wrong kind is malformed, not
                    // merely an unconfirmed binding.
                    for (res, r, expected) in [
                        (&from_res, from, NodeKind::Verification),
                        (&to_res, to, NodeKind::Remediation),
                    ] {
                        if let Resolution::Node(id) = res
                            && local_kind(id).is_some_and(|k| k != expected)
                        {
                            return Err(NormalizeError::WrongKindEndpoint {
                                record: SourceRevision {
                                    source_id: prov.identity.source_id.clone(),
                                    revision: prov.identity.revision.clone(),
                                },
                                endpoint: source_revision(r),
                            });
                        }
                    }
                    // Run→Verification via the remediation's execution —
                    // every hop is source-asserted and independent of the
                    // head binding, so it is emitted even when VALIDATES
                    // stays unconfirmed.
                    if let Some(execution) = entity_at(to).and_then(|b| match &b.data {
                        RecordData::Entity {
                            entity: protocol::EntityPayload::RepairAttempt { execution, .. },
                        } => Some(execution.clone()),
                        _ => None,
                    }) {
                        emit(
                            &mut edges,
                            prov.clone(),
                            EdgeKind::HasVerification,
                            &execution,
                            from,
                            resolve(&execution),
                            resolve(from),
                            state.clone(),
                        )?;
                    } else if matches!(to_res, Resolution::Stored(_)) {
                        // The remediation lives in stored history; its
                        // execution hop cannot be derived in this batch.
                        unplaceable(
                            &mut coverage,
                            &prov,
                            CoverageCode::UnplaceableRelation,
                            "The remediation is in stored history; its execution hop cannot be derived.",
                        );
                    }
                    // VALIDATES binds only when tested_head equals the
                    // remediation's resulting head (plan §6). A tombstone
                    // retracts the relation outright — head confirmation
                    // is meaningless for a retraction, and the endpoints
                    // may live in stored history where the heads cannot
                    // be re-evaluated.
                    let tested = entity_at(from).and_then(|b| match &b.data {
                        RecordData::Entity {
                            entity: protocol::EntityPayload::Verification { tested_head, .. },
                        } => tested_head.clone(),
                        _ => None,
                    });
                    let result_head = entity_at(to).and_then(|b| match &b.data {
                        RecordData::Entity {
                            entity: protocol::EntityPayload::RepairAttempt { result_head, .. },
                        } => result_head.clone(),
                        _ => None,
                    });
                    let bound = matches!(state, EdgeState::Retracted { .. })
                        || matches!(
                            (tested.as_ref(), result_head.as_ref()),
                            (Some(t), Some(r)) if t == r
                        );
                    if !bound {
                        unplaceable(
                            &mut coverage,
                            &prov,
                            CoverageCode::UnconfirmedHeadBinding,
                            "tested_head does not match the remediation's resulting head; no VALIDATES edge created.",
                        );
                        continue;
                    }
                    emit(
                        &mut edges,
                        prov,
                        EdgeKind::Validates,
                        from,
                        to,
                        from_res,
                        to_res,
                        state,
                    )?;
                }
            }
        }
    }

    Ok(EvidenceBatch {
        installation: InstallationId(installation.into()),
        epoch: StoreEpoch(epoch.into()),
        snapshot_seq: first.snapshot_seq,
        nodes,
        edges,
        coverage,
    })
}

// =========================================================================
// Sync engine — P0..P6 orchestration (issue #18, docs/architecture.md)
// =========================================================================
//
// `sync` is the exclusive writer: acquire the home lock, stage each
// fetched page verbatim, promote the completed page set to durable
// receipts, fetch and verify artifacts, normalize the staged batch
// against the store's retained revisions, then publish everything in one
// graph transaction — including the checkpoint, which never advances
// outside it. Failure classifications follow the s0 recovery matrix
// (RM-1..RM-22) via `docs/source-contract.md`.

use crate::graph::{CommitInput, GraphStore, RecordLink, RecordRevision, SourceState};
use crate::home::Home;
use crate::limits::{ARTIFACT_MAX_BYTES, Limits};
use crate::lock::{HomeLock, LockMode};
use crate::objects::store_artifact;
use crate::output::RuiError;
use crate::protocol::{ArtifactRequest, ErrorCode, ExportRequest, ProtocolVersion};
use crate::source::{EvidenceSource, SourceError, classify_validation};
use crate::staging::{StagingDir, SyncId};
use std::fs;
use std::time::Instant;

/// One completed sync's report — the document P6 emits. The CLI layer
/// owns wrapping it in the answer envelope; the engine returns it typed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SyncReport {
    /// This sync's opaque id — the same value committed as `receipt_id`.
    pub sync_id: String,
    pub installation_id: String,
    pub store_epoch: String,
    /// The snapshot sequence the export stayed pinned to (RM-19).
    pub snapshot_seq: u64,
    /// The committed checkpoint — the only resume token.
    pub checkpoint: String,
    /// `receipts/<receipt_id>/` holding this export's raw pages.
    pub receipt_id: String,
    /// Export pages delivered this sync.
    pub pages: u64,
    /// Entity + link record revisions this export delivered.
    pub records: u64,
    /// Artifact descriptors fetched and verified this sync.
    pub artifacts: u64,
    /// Domain nodes, edges and coverage rows the normalized batch carried.
    pub nodes: u64,
    pub edges: u64,
    pub coverage: u64,
    /// `true` when the export delivered nothing the store does not
    /// already hold — no record revision whose `(source_id, revision)`
    /// key is absent from the stored ledger and no new coverage rows.
    /// Redelivering stored revisions is an idempotent upsert (RM-21), so
    /// it reports unchanged even though `records` counts every delivered
    /// revision. A delta re-declaring an identical gap merges
    /// idempotently and still reports unchanged.
    pub unchanged: bool,
}

/// Where a fault-injection sync dies or faults. Debug/test-only at the
/// injection site — the recovery matrix's kill rows are exercised by
/// panicking here, which is observably a kill: no cleanup runs, the
/// lock guard and store handle drop on unwind, and the artifacts left
/// behind (orphan staging, durable receipts/objects, a committed or
/// absent checkpoint) match a dead process's. The type itself is
/// compiled into all builds so `sync_inner`'s signature stays uniform;
/// only [`sync_crash_at`] can supply `Some`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub enum CrashPoint {
    /// Panic inside the P2 loop before fetch number `n` (0 = before the
    /// first export call): orphan staged pages, nothing published.
    DuringFetch(usize),
    /// Panic inside P3 before artifact store number `n`: promoted
    /// receipts plus `n` published objects, nothing committed.
    DuringArtifacts(usize),
    /// Panic just before the P5 transaction: receipts and objects are
    /// durable, the checkpoint is not.
    BeforeCommit,
    /// Panic just after the transaction commits, before the P6 report
    /// (RM-17): everything is committed, the caller just never hears.
    AfterCommit,
    /// No panic — run the commit through the store's abort injection so
    /// the transaction rolls back after `n` successful writes (RM-15):
    /// the sync fails as a store error and nothing publishes.
    CommitAbort(usize),
}

/// Run one sync over `source` against `home` under `limits`
/// (docs/architecture.md P0–P6). Returns the P6 report; every failure
/// path leaves published state untouched and returns the matrix's
/// classified error — stdout carries no partial document.
pub fn sync(
    home: &Home,
    source: &mut dyn EvidenceSource,
    limits: &Limits,
) -> Result<SyncReport, RuiError> {
    sync_inner(home, source, limits, None)
}

/// Like [`sync`] but dies at `at`. Exists to test the recovery matrix's
/// process-kill rows; never called by production paths.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn sync_crash_at(
    home: &Home,
    source: &mut dyn EvidenceSource,
    limits: &Limits,
    at: CrashPoint,
) -> Result<SyncReport, RuiError> {
    sync_inner(home, source, limits, Some(at))
}

fn sync_inner(
    home: &Home,
    source: &mut dyn EvidenceSource,
    limits: &Limits,
    crash_at: Option<CrashPoint>,
) -> Result<SyncReport, RuiError> {
    // The 180 s sync deadline bounds the wall-clock of the whole call
    // (RM-13), lock and staging included. The separate per-call source
    // budget (`source_call_timeout`, RM-2) is handed to every adapter
    // call below; the adapter owns the transport and reports
    // `SourceError::Timeout`. The engine can only check the sync
    // deadline between calls — never conflate the two classes.
    let started = Instant::now();
    // P0: validate the home, then take the exclusive writer lock (RM-1).
    home.validate()?;
    let mut home_lock = HomeLock::open(&home.lock_path())?;
    let _guard = home_lock.acquire(LockMode::Exclusive)?;

    // P1: a fresh staging dir for this sync, then sweep the orphans dead
    // syncs left — only safe now, under the exclusive lock.
    let sync_id = SyncId::generate();
    let staging_root = home.path().join("staging");
    let staging = StagingDir::create(&staging_root, &sync_id)?;
    if let Err(e) = StagingDir::sweep_orphans(&staging_root, Some(&sync_id)) {
        // Don't leave this sync's own staging behind when the sweep
        // aborts the run.
        let _ = staging.cleanup();
        return Err(e);
    }

    // The merged s0 spec discards staging on failure as well as success —
    // a later P1 sweep is the fallback if removal itself fails. (Issue
    // #16's preserve-on-failure criterion diverges from the spec and is
    // flagged for a human decision on its PR.)
    let result = run_sync_body(home, source, limits, &sync_id, &staging, crash_at, started);
    // Cleanup failure is non-fatal: an orphaned dir is reclaimed by the
    // next sync's P1 sweep, so the report/error stands.
    let _ = staging.cleanup();
    result
}

#[allow(clippy::too_many_lines)]
fn run_sync_body(
    home: &Home,
    source: &mut dyn EvidenceSource,
    limits: &Limits,
    sync_id: &SyncId,
    staging: &StagingDir,
    crash_at: Option<CrashPoint>,
    started: Instant,
) -> Result<SyncReport, RuiError> {
    // Exceeding the deadline is a configured-limit failure (RM-13),
    // shared by the RM-3 restart.
    let deadline = |phase: &str| -> Result<(), RuiError> {
        if started.elapsed() > limits.sync_deadline {
            Err(limit_exceeded("sync_deadline_secs", phase))
        } else {
            Ok(())
        }
    };
    let receipts_root = home.path().join("receipts");
    let objects_root = home.path().join("objects/sha256");

    // The store opens under the exclusive lock so the stored checkpoint
    // can seed the export request and the stored generation can pin the
    // home's identity. Relate holds its own writer lock on `graph/`
    // until this handle drops.
    let mut store = GraphStore::open(&home.path().join("graph"))?;
    let stored_state = store.source_state()?;
    let stored_checkpoint = stored_state.as_ref().map(|s| s.checkpoint.clone());

    // ---- P2: fetch-pages -------------------------------------------------
    // Resume with `after` = the stored checkpoint (the only resume
    // token); cursors live and die inside this loop.
    let initial_request = ExportRequest {
        protocol_version: ProtocolVersion::V1,
        after: stored_checkpoint,
        cursor: None,
        limit: page_limit(limits),
    };
    let mut request = initial_request.clone();
    let mut pages: Vec<ExportPage> = Vec::new();
    let mut fetched_at: Option<i64> = None;
    let mut index = 0usize;
    let mut record_count = 0u64;
    let mut json_bytes = 0u64;
    let mut snapshot_retried = false;
    loop {
        deadline("fetch-pages")?;
        if let Some(CrashPoint::DuringFetch(n)) = crash_at
            && index == n
        {
            panic!("sync crash injection at P2 fetch #{n}");
        }
        match source.export_page(&request, limits.source_call_timeout) {
            // RM-3: one transparent restart — discard the staged
            // sequence and begin a new export from the stored
            // checkpoint on the same budgets. A second expiry fails.
            Err(SourceError::Protocol(reason))
                if reason.code == ErrorCode::SnapshotExpired && !snapshot_retried =>
            {
                snapshot_retried = true;
                clear_staged_pages(staging)?;
                pages.clear();
                fetched_at = None;
                index = 0;
                record_count = 0;
                json_bytes = 0;
                request = initial_request.clone();
            }
            Err(e) => return Err(e.to_rui_error()),
            Ok(fetched) => {
                let next_json_bytes = json_bytes + fetched.raw.len() as u64;
                let next_record_count =
                    record_count + (fetched.page.entities.len() + fetched.page.links.len()) as u64;
                if next_json_bytes > limits.export_json_bytes {
                    return Err(limit_exceeded("export_json_bytes", "fetch-pages"));
                }
                if next_record_count > limits.records_per_export {
                    return Err(limit_exceeded("records_per_export", "fetch-pages"));
                }
                staging.write_page(index, &fetched.raw)?;
                let page = fetched.page;
                if index == 0 {
                    fetched_at = fetched.as_of.map(|t| t as i64);
                    if let Some(stored) = &stored_state
                        && (page.installation_id != stored.installation_id
                            || page.store_epoch != stored.store_epoch)
                    {
                        // RM-4: a new history generation requires a
                        // separate home — never silently reuse.
                        return Err(RuiError::conflict(format!(
                            "export identity changed: stored {}/{} but the source reports {}/{} \
                             — a separate home is required for a new history generation",
                            stored.installation_id,
                            stored.store_epoch,
                            page.installation_id,
                            page.store_epoch,
                        )));
                    }
                }
                json_bytes = next_json_bytes;
                record_count = next_record_count;
                index += 1;
                // Page validation (inside export_page) already enforced
                // the next_cursor/checkpoint XOR — a non-terminal page
                // always carries its cursor.
                let terminal = page.checkpoint.is_some();
                let next_cursor = page.next_cursor.clone();
                pages.push(page);
                if terminal {
                    break;
                }
                request = ExportRequest {
                    protocol_version: ProtocolVersion::V1,
                    after: None,
                    cursor: next_cursor,
                    limit: page_limit(limits),
                };
            }
        }
    }
    // Batch-level sequence checks (RM-5/RM-22): links may resolve on
    // later pages, so validation is per-batch, not per-page. A rejected
    // sequence dies in staging — no unreferenced receipts.
    protocol::validate_page_sequence(&initial_request, &pages)
        .map_err(|e| classify_validation(&e))?;
    // The validated page set becomes durable receipts before any commit
    // attempt, so a post-commit crash (RM-17) cannot lose them.
    staging.promote_pages(&receipts_root)?;

    // ---- P3: fetch-artifacts ----------------------------------------------
    // Each deduplicated descriptor the export declared `available`
    // (repeats are identical by wire validation). Unavailable and
    // retention-expired descriptors are never fetched — their absence is
    // coverage, not an error (RM-9).
    let mut descriptors: BTreeMap<&str, &protocol::ArtifactDescriptor> = BTreeMap::new();
    for page in &pages {
        for descriptor in &page.artifacts {
            descriptors
                .entry(descriptor.artifact_id.as_str())
                .or_insert(descriptor);
        }
    }
    let mut artifact_count = 0u64;
    let mut artifact_bytes = 0u64;
    for descriptor in descriptors.values() {
        // RM-10: the 8 MiB cap is contractual — a declared oversize is
        // a bound violation (exit 2), not a transient failure, and the
        // contract binds every descriptor, available or not (wire
        // validation only enforces it for `available` ones).
        if descriptor.byte_length > ARTIFACT_MAX_BYTES {
            return Err(RuiError::schema(format!(
                "artifact {} declares {} bytes, exceeding the contractual {}-byte cap",
                descriptor.artifact_id, descriptor.byte_length, ARTIFACT_MAX_BYTES
            )));
        }
        if descriptor.availability != protocol::Availability::Available {
            continue;
        }
        deadline("fetch-artifacts")?;
        if let Some(CrashPoint::DuringArtifacts(n)) = crash_at
            && artifact_count as usize == n
        {
            panic!("sync crash injection at P3 artifact #{n}");
        }
        let request = ArtifactRequest {
            protocol_version: ProtocolVersion::V1,
            artifact_id: descriptor.artifact_id.clone(),
            sha256: descriptor.sha256.clone(),
        };
        let bytes = source
            .fetch_artifact(&request, limits.source_call_timeout)
            .map_err(|e| e.to_rui_error())?;
        if bytes.len() as u64 > ARTIFACT_MAX_BYTES {
            return Err(RuiError::schema(format!(
                "artifact {} fetched {} bytes, exceeding the contractual {}-byte cap",
                descriptor.artifact_id,
                bytes.len(),
                ARTIFACT_MAX_BYTES
            )));
        }
        artifact_bytes += bytes.len() as u64;
        if artifact_bytes > limits.artifact_bytes_per_sync {
            return Err(limit_exceeded("artifact_bytes_per_sync", "fetch-artifacts"));
        }
        store_artifact(&objects_root, &staging.tmp_dir(), descriptor, &bytes)?;
        artifact_count += 1;
    }

    // ---- P4: normalize ----------------------------------------------------
    // Delta endpoints resolve against the store's retained revisions;
    // unresolved, non-node or wrong-kind endpoints are malformed-export
    // failures (RM-8). In-memory only — nothing published yet.
    let stored_index = store.stored_index()?;
    let batch = normalize(&WireBatch {
        pages: &pages,
        fetched_at,
        stored: Some(&stored_index),
    })
    .map_err(map_normalize_error)?;
    deadline("normalize")?;
    // `unchanged` means the export delivered nothing the store does not
    // already hold. `record_count` counts every delivered revision, so it
    // cannot answer that: a re-sync may redeliver stored revisions, and
    // the ledger MERGE upserts them without adding a row. Count only
    // revisions whose `(source_id, revision)` key is absent from the
    // stored ledger, and separately count genuinely new coverage rows. A
    // delta re-declaring an identical gap produces an identical coverage
    // row that merges idempotently.
    let stored_coverage = store.coverage()?;
    let new_coverage = batch.coverage.iter().any(|c| !stored_coverage.contains(c));
    let records = record_revisions(&pages).map_err(|e| classify_validation(&e))?;
    let has_new_records = records
        .iter()
        .any(|r| !stored_index.contains_record(&r.source_id, &r.revision));

    // ---- P5: commit -------------------------------------------------------
    deadline("commit")?;
    if let Some(CrashPoint::BeforeCommit) = crash_at {
        panic!("sync crash injection before the P5 commit");
    }
    let first = &pages[0];
    let checkpoint = pages
        .last()
        .expect("a validated sequence is never empty")
        .checkpoint
        .clone()
        .expect("the final page carries the checkpoint");
    let source_state = SourceState {
        installation_id: first.installation_id.clone(),
        store_epoch: first.store_epoch.clone(),
        protocol_version: protocol::PROTOCOL.to_string(),
        mapping_version: MAPPING_VERSION.to_string(),
        checkpoint: checkpoint.clone(),
        snapshot_seq: first.snapshot_seq,
        last_sync: now_epoch_secs(),
        receipt_id: Some(sync_id.to_string()),
        record_count,
        artifact_count,
    };
    // The single published-state mutation: nodes, edges, coverage, the
    // record ledger and the checkpoint commit or abort together.
    let input = CommitInput {
        batch: &batch,
        records: &records,
        source_state: &source_state,
    };
    commit_batch(&mut store, &input, crash_at)?;
    if let Some(CrashPoint::AfterCommit) = crash_at {
        panic!("sync crash injection after the P5 commit");
    }

    // ---- P6: report -------------------------------------------------------
    Ok(SyncReport {
        sync_id: sync_id.to_string(),
        installation_id: first.installation_id.clone(),
        store_epoch: first.store_epoch.clone(),
        snapshot_seq: first.snapshot_seq,
        checkpoint,
        receipt_id: sync_id.to_string(),
        pages: pages.len() as u64,
        records: record_count,
        artifacts: artifact_count,
        nodes: batch.nodes.len() as u64,
        edges: batch.edges.len() as u64,
        coverage: batch.coverage.len() as u64,
        unchanged: !has_new_records && !new_coverage,
    })
}

/// Commit through the abort injection when a `CommitAbort` fault is
/// armed, so RM-15 exercises a real mid-transaction rollback. The
/// injection exists only in debug builds; release always commits
/// straight through — `crash_at` is `None` there anyway.
#[cfg(debug_assertions)]
fn commit_batch(
    store: &mut GraphStore,
    input: &CommitInput<'_>,
    crash_at: Option<CrashPoint>,
) -> Result<(), RuiError> {
    if let Some(CrashPoint::CommitAbort(n)) = crash_at {
        return store.commit_fail_at(input, n);
    }
    store.commit(input)
}

#[cfg(not(debug_assertions))]
fn commit_batch(
    store: &mut GraphStore,
    input: &CommitInput<'_>,
    _crash_at: Option<CrashPoint>,
) -> Result<(), RuiError> {
    store.commit(input)
}

/// Empty the staging dirs for the RM-3 restart — the aborted sequence
/// is never a resume boundary. `tmp/` is recreated too so the restart
/// returns staging to its P1 state even if artifact scratch ever lands
/// before a later restart.
fn clear_staged_pages(staging: &StagingDir) -> Result<(), RuiError> {
    for dir in [staging.path().join("pages"), staging.tmp_dir()] {
        fs::remove_dir_all(&dir).map_err(|e| {
            RuiError::store(format!("failed to remove staged {}: {e}", dir.display()))
        })?;
        fs::create_dir(&dir).map_err(|e| {
            RuiError::store(format!("failed to recreate staged {}: {e}", dir.display()))
        })?;
    }
    Ok(())
}

/// RM-13: a configured-limit overrun is an explicit schema error named
/// `limit_exceeded` — never silent truncation published as a full sync.
fn limit_exceeded(name: &str, phase: &str) -> RuiError {
    RuiError::schema(format!("limit_exceeded: {name} during {phase}"))
}

/// The configured per-page request size; `Limits` construction already
/// bounded it to the contractual hard max (500), which fits `u16`.
fn page_limit(limits: &Limits) -> u16 {
    limits.records_per_page as u16
}

/// The commit's ledger input: every record revision as the wire emitted
/// it — including folded records (works, invocations, rounds) the domain
/// batch does not carry. Link records carry their declared relation and
/// endpoints into the ledger so reads can attribute bindings that
/// produced no edge. Every record was already wire-validated in the page
/// sequence, so a parse failure here is unreachable but still surfaced
/// as its own classification.
fn record_revisions(pages: &[ExportPage]) -> Result<Vec<RecordRevision>, ValidationError> {
    let mut records = Vec::new();
    let push = |records: &mut Vec<RecordRevision>, r: &Record, link| {
        records.push(RecordRevision {
            source_id: r.source_id.clone(),
            revision: r.revision.clone(),
            revision_seq: r.revision_seq,
            body_sha256: r.body_sha256.clone(),
            link,
        });
    };
    for page in pages {
        for r in &page.entities {
            push(&mut records, r, None);
        }
        for r in &page.links {
            let body = protocol::parse_record(r, protocol::RecordKind::Link)?;
            let (relation, from, to, tombstone) = match body.data {
                RecordData::Link { relation, from, to } => (relation, from, to, false),
                RecordData::LinkTombstone {
                    relation, from, to, ..
                } => (relation, from, to, true),
                _ => return Err(ValidationError::InvalidField),
            };
            push(
                &mut records,
                r,
                Some(RecordLink {
                    relation: serde_json::to_value(relation)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .ok_or(ValidationError::InvalidField)?,
                    from_source_id: from.source_id,
                    from_revision: from.revision,
                    to_source_id: to.source_id,
                    to_revision: to.revision,
                    tombstone,
                }),
            );
        }
    }
    Ok(records)
}

/// Normalize failure → exit class. Endpoint and consistency errors are
/// malformed exports (RM-8, schema); a wire parse error keeps its own
/// classification.
fn map_normalize_error(e: NormalizeError) -> RuiError {
    match e {
        NormalizeError::Wire(v) => classify_validation(&v),
        NormalizeError::DanglingEndpoint { .. }
        | NormalizeError::NonNodeEndpoint { .. }
        | NormalizeError::WrongKindEndpoint { .. }
        | NormalizeError::InconsistentInstallation
        | NormalizeError::InconsistentEpoch
        | NormalizeError::InconsistentSnapshot
        | NormalizeError::EmptyBatch => RuiError::schema(format!("normalize failed: {e}")),
    }
}

/// Epoch seconds for `last_sync` — informational provenance only, so a
/// clock set before the epoch degrades to `0` rather than failing a
/// sync that has nothing to do with wall time.
fn now_epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

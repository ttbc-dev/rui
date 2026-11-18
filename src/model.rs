//! Domain evidence model: nodes, edges, assertions, and identity.
//!
//! Wire types live in `crate::protocol` and are never reused here. Local IDs,
//! revisions, digests and statuses are distinct types so mixing them is a
//! compile error (project plan §6).

use crate::protocol;

macro_rules! newtype {
    ($name:ident) => {
        #[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub String);
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

newtype!(InstallationId);
newtype!(StoreEpoch);
newtype!(SourceId);
newtype!(Revision);
newtype!(Head);
newtype!(Digest);
newtype!(NodeId);
newtype!(EdgeId);

/// Deterministic local ID from an ordered tuple of identity components
/// (installation, epoch, source_id, revision, plus kind/endpoints for
/// edges). Never derived from body text, PR numbers, or timestamps
/// (plan §6). The tuple is serialized so components cannot collide
/// across a separator boundary.
fn derive_id(parts: &[&str]) -> String {
    let joined = serde_json::to_string(parts).expect("string tuple is always serializable");
    protocol::sha256(joined.as_bytes())
}

/// Identity of one immutable source revision, seen from this installation.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct SourceIdentity {
    pub installation: InstallationId,
    pub epoch: StoreEpoch,
    pub source_id: SourceId,
    pub revision: Revision,
    pub revision_seq: u64,
}

impl SourceIdentity {
    pub fn node_id(&self) -> NodeId {
        NodeId(derive_id(&[
            self.installation.as_str(),
            self.epoch.as_str(),
            self.source_id.as_str(),
            self.revision.as_str(),
        ]))
    }

    /// Edge identity: the source link revision plus the emitted edge's kind
    /// and endpoints. One link record can legitimately emit several edges
    /// (a work-level relation fans out to every run of that work), so the
    /// discriminant keeps each edge's ID unique.
    pub fn edge_id(&self, kind: EdgeKind, from: &NodeId, to: &NodeId) -> EdgeId {
        EdgeId(derive_id(&[
            self.installation.as_str(),
            self.epoch.as_str(),
            self.source_id.as_str(),
            self.revision.as_str(),
            kind.tag(),
            from.as_str(),
            to.as_str(),
        ]))
    }
}

/// Reference to a source revision without local identity resolution.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct SourceRevision {
    pub source_id: SourceId,
    pub revision: Revision,
}

/// Assertion kinds (plan §6): how this record entered the source ledger.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub enum Assertion {
    Observed,
    SourceClaim,
    HumanInference {
        author: String,
        tool: String,
        version: String,
        rationale: String,
    },
    ModelInterpretation {
        author: String,
        tool: String,
        version: String,
        rationale: String,
    },
}

impl Assertion {
    pub fn kind(&self) -> AssertionKind {
        match self {
            Self::Observed => AssertionKind::Observed,
            Self::SourceClaim => AssertionKind::SourceClaim,
            Self::HumanInference { .. } => AssertionKind::HumanInference,
            Self::ModelInterpretation { .. } => AssertionKind::ModelInterpretation,
        }
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum AssertionKind {
    Observed,
    SourceClaim,
    HumanInference,
    ModelInterpretation,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub enum Locator {
    JsonPointer(String),
    ByteRange { start: u64, end: u64 },
}

/// Where a record's raw material lives in a fetched artifact.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct SourceReference {
    pub artifact_id: String,
    pub sha256: Digest,
    pub locator: Locator,
}

/// Shared stored information for every node and edge revision (plan §6).
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub identity: SourceIdentity,
    pub body_sha256: Digest,
    /// Source change sequence (the wire `change_seq`).
    pub source_seq: u64,
    pub assertion: Assertion,
    pub source_refs: Vec<SourceReference>,
    /// When this installation fetched the record (`envelope.as_of`).
    pub fetched_at: Option<i64>,
    pub mapping_version: u32,
}

/// Bump when normalize's mapping rules change so stored data is attributable.
pub const MAPPING_VERSION: u32 = 1;

macro_rules! status {
    ($name:ident { $($variant:ident),+ }) => {
        #[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl From<protocol::State> for $name {
            fn from(s: protocol::State) -> Self {
                match s {
                    $(protocol::State::$variant => Self::$variant),+
                }
            }
        }
    };
}

status!(RunState {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    Unknown
});
status!(InvocationState {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    Unknown
});
status!(RemediationStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    Unknown
});
status!(VerificationStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    Unknown
});
status!(OutcomeStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    Unknown
});

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum FindingStatus {
    Open,
    Accepted,
    Dismissed,
    Resolved,
    Unknown,
}

/// How a requirement or invariant entered the ledger.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum Attribution {
    Dispatch,
    Annotation,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeScope {
    Execution,
    Review,
    Publication,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum VerificationScope {
    Targeted,
    Workspace,
    Integration,
    Unknown,
}

/// Node payloads per plan §6. `Work`, `Invocation` and `ReviewRound` records
/// are not independent nodes: Work collapses to `Run.work`, Invocation folds
/// into `Run.invocations`, ReviewRound folds into `Run.rounds` and each
/// finding/remediation's `round` attribute.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub enum NodeData {
    Run(RunData),
    Requirement(RequirementData),
    Invariant(InvariantData),
    Finding(FindingData),
    Remediation(RemediationData),
    Verification(VerificationData),
    Outcome(OutcomeData),
    /// A tombstone revision: the record was explicitly retracted. The prior
    /// revision stays in the batch under the same `source_id`. `of` keeps
    /// the retracted entity's original kind so endpoint checks still
    /// apply to the tombstone revision.
    Retracted {
        of: NodeKind,
        reason: String,
    },
}

impl NodeData {
    /// The node's kind for edge-endpoint checking. `None` means the kind
    /// is unknowable locally — only nodes resolved from stored history
    /// hit that case; retracted nodes report their original kind.
    pub fn kind(&self) -> Option<NodeKind> {
        match self {
            Self::Run(_) => Some(NodeKind::Run),
            Self::Requirement(_) => Some(NodeKind::Requirement),
            Self::Invariant(_) => Some(NodeKind::Invariant),
            Self::Finding(_) => Some(NodeKind::Finding),
            Self::Remediation(_) => Some(NodeKind::Remediation),
            Self::Verification(_) => Some(NodeKind::Verification),
            Self::Outcome(_) => Some(NodeKind::Outcome),
            Self::Retracted { of, .. } => Some(*of),
        }
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct InvocationData {
    pub source: SourceRevision,
    /// Record ordering key — all revisions of an invocation fold in and
    /// consumers select the current one by `revision_seq`.
    pub revision_seq: u64,
    pub process_attempt_id: String,
    pub state: InvocationState,
    /// A later tombstone revision retracted this invocation record.
    pub retracted: bool,
}

/// A review round folded into its run. `retracted` is set when a later
/// tombstone revision retired the round record; `revision_seq` lets
/// consumers select the current revision among folded entries.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct RoundRef {
    pub source: SourceRevision,
    pub revision_seq: u64,
    pub retracted: bool,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct RunData {
    pub work: SourceRevision,
    /// A later tombstone revision retracted the work record this run
    /// belongs to. The run itself stays — only the work attribute is
    /// marked retired.
    pub work_retracted: bool,
    pub execution_id: String,
    pub state: RunState,
    pub base_head: Option<Head>,
    pub result_head: Option<Head>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub invocations: Vec<InvocationData>,
    pub rounds: Vec<RoundRef>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct RequirementData {
    pub requirement_id: String,
    pub text: Option<String>,
    pub category: Option<String>,
    pub provenance: Attribution,
    pub source_revision: Option<SourceRevision>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct InvariantData {
    pub invariant_id: String,
    pub text: Option<String>,
    pub category: Option<String>,
    pub provenance: Attribution,
    pub source_revision: Option<SourceRevision>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct FindingData {
    pub occurrence_id: String,
    pub source_finding_key: String,
    pub round: SourceRevision,
    pub reviewed_head: Option<Head>,
    pub body: Option<String>,
    pub status: FindingStatus,
    pub category: Option<String>,
    pub invariants: Vec<SourceRevision>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct RemediationData {
    pub attempt_id: String,
    pub execution: SourceRevision,
    pub round: Option<SourceRevision>,
    pub target_head: Option<Head>,
    pub result_head: Option<Head>,
    pub status: RemediationStatus,
    pub sequence: Option<u64>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct VerificationData {
    pub check_id: String,
    pub name: String,
    pub tested_head: Option<Head>,
    pub status: VerificationStatus,
    pub scope: VerificationScope,
    pub exit_code: Option<i32>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct OutcomeData {
    pub outcome_id: String,
    pub execution: SourceRevision,
    pub scope: OutcomeScope,
    pub status: OutcomeStatus,
    pub head: Option<Head>,
}

/// One immutable node revision. Prior revisions of the same `source_id` stay
/// in the batch; consumers select the current revision by `revision_seq`.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub provenance: Provenance,
    pub data: NodeData,
}

/// Kind of a domain node for edge-endpoint type checking. Only nodes
/// resolved from stored history lack a local kind; retracted nodes carry
/// their entity's original kind from the tombstone.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Run,
    Requirement,
    Invariant,
    Finding,
    Remediation,
    Verification,
    Outcome,
}

/// The closed edge set (plan §6). No relation outside this list is created.
#[derive(
    Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum EdgeKind {
    /// Run → Requirement or Remediation → Finding
    Addresses,
    /// Run → Invariant
    MustPreserve,
    /// Run → Finding
    HasFinding,
    /// Run → Remediation
    HasRemediation,
    /// Run → Verification
    HasVerification,
    /// Finding → Invariant
    Violates,
    /// Verification → Remediation: "is the verification target". Never means
    /// success by itself.
    Validates,
    /// Run → Outcome
    ResultedIn,
}

impl EdgeKind {
    fn tag(&self) -> &'static str {
        match self {
            Self::Addresses => "addresses",
            Self::MustPreserve => "must_preserve",
            Self::HasFinding => "has_finding",
            Self::HasRemediation => "has_remediation",
            Self::HasVerification => "has_verification",
            Self::Violates => "violates",
            Self::Validates => "validates",
            Self::ResultedIn => "resulted_in",
        }
    }

    /// Allowed `(from, to)` node-kind pairs for this edge kind. Endpoints
    /// resolved from stored history carry no local kind and are accepted
    /// for any pair; retracted endpoints are checked by their original
    /// kind.
    pub fn expected_endpoints(&self) -> &'static [(NodeKind, NodeKind)] {
        use NodeKind::*;
        match self {
            Self::Addresses => &[(Run, Requirement), (Remediation, Finding)],
            Self::MustPreserve => &[(Run, Invariant)],
            Self::HasFinding => &[(Run, Finding)],
            Self::HasRemediation => &[(Run, Remediation)],
            Self::HasVerification => &[(Run, Verification)],
            Self::Violates => &[(Finding, Invariant)],
            Self::Validates => &[(Verification, Remediation)],
            Self::ResultedIn => &[(Run, Outcome)],
        }
    }
}

/// One immutable edge revision. A `LinkTombstone` revision arrives as an edge
/// with `state: Retracted` sharing the asserted edge's `source_id`.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct Edge {
    pub id: EdgeId,
    pub provenance: Provenance,
    pub kind: EdgeKind,
    pub from: NodeId,
    pub to: NodeId,
    pub state: EdgeState,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub enum EdgeState {
    Asserted,
    Retracted { reason: String },
}

/// Evidence coverage: what the source declared absent plus relations the
/// mapping could not place. A gap is never completed into an edge.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct Coverage {
    pub class: EvidenceClass,
    pub code: CoverageCode,
    pub scope: CoverageScope,
    pub reason: String,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceClass {
    Body,
    Relation,
    Artifact,
    History,
    Intent,
}

/// Source-declared gap codes plus mapping-derived coverage reasons.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum CoverageCode {
    NotRecorded,
    NotYetObserved,
    RetentionExpired,
    SourceUnavailable,
    /// `tested_head == resulting_head` could not be confirmed, so no
    /// VALIDATES edge was created (plan §6).
    UnconfirmedHeadBinding,
    /// A source-asserted relation could not be placed on the domain graph
    /// (e.g. its container run is outside the exported history).
    UnplaceableRelation,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub enum CoverageScope {
    Revision {
        source_id: SourceId,
        revision: Revision,
    },
    Artifact {
        artifact_id: String,
        sha256: Digest,
    },
    History {
        before_seq: u64,
    },
}

/// One normalized export: all node/edge revisions plus coverage.
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct EvidenceBatch {
    pub installation: InstallationId,
    pub epoch: StoreEpoch,
    pub snapshot_seq: u64,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub coverage: Vec<Coverage>,
}

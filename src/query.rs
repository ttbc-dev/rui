//! R3 `history`: the repair-attempt history for one finding, answered
//! strictly from committed evidence.
//!
//! The query resolves the finding by its source finding key, collects the
//! remediation attempts bound to it through asserted `ADDRESSES` edges, and
//! reports each attempt's bound verifications (`VALIDATES` edges) plus the
//! `verification_tests_repair` bindings the source declared but the mapping
//! withheld (`UnconfirmedHeadBinding` coverage) as explicitly unbound.
//! Nothing is inferred: every reported fact traces to a stored node, edge,
//! ledger link row, or coverage row. Declared gaps downgrade the answer
//! rather than being silently completed (plan §8).

use crate::graph::{GraphStore, LinkRow};
use crate::model::{Coverage, CoverageScope, Edge, EdgeKind, Node, NodeData, NodeKind};
use crate::output::{AnswerStatus, RuiError};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Default bundle cap (plan §8).
pub const DEFAULT_BUNDLES: usize = 5;
/// Hard bundle cap (plan §8) — larger `--limit` values are a usage error.
pub const MAX_BUNDLES: usize = 20;
/// Bounded-scan cap (plan §8): vertices, edges and ledger rows inspected
/// beyond this bound truncate the answer instead of claiming completeness.
pub const MAX_ROWS_SCANNED: u64 = 2000;

/// `verification_tests_repair` is the only link relation `history` resolves.
const VERIFICATION_BINDING_RELATION: &str = "verification_tests_repair";

/// One `history` request.
pub struct HistoryQuery<'a> {
    /// The finding's source-level `source_finding_key`.
    pub finding: &'a str,
    /// Bundle cap; the CLI clamps to `1..=MAX_BUNDLES`.
    pub limit: usize,
}

/// The resolved answer, ready for the §8 envelope.
#[derive(Debug)]
pub struct HistoryReport {
    pub status: AnswerStatus,
    /// Serialized attempt bundles (`bundles` member of the envelope).
    pub bundles: Vec<serde_json::Value>,
    /// Committed checkpoint of the index the answer was read from.
    pub last_sync: Option<String>,
    /// Coverage rows in force at that checkpoint.
    pub coverage: Vec<Coverage>,
    pub missing_conditions: Vec<String>,
    pub warnings: Vec<String>,
    pub truncated: bool,
    pub dropped_bundles: u64,
    pub rows_inspected: u64,
}

/// One attempt's verification evidence.
#[derive(Debug)]
enum VerificationBinding {
    /// An asserted `VALIDATES` edge exists: the check ran against the
    /// attempt's result head.
    Bound { verification: Node, edge: Edge },
    /// The source declared the binding but `tested_head == result_head`
    /// could not be confirmed, so no `VALIDATES` edge was written. The
    /// link record itself is the evidence; `verification` is the check
    /// record when its current revision is still visible.
    Unbound {
        verification: Option<Node>,
        link: LinkRow,
        reason: String,
    },
}

/// One ordered repair attempt and its verification evidence.
#[derive(Debug)]
struct AttemptBundle {
    attempt: Node,
    binding_edge: Edge,
    verifications: Vec<VerificationBinding>,
}

/// The report for a home whose store has never committed: an empty index
/// answers `unanswerable` with the honest missing condition — never a
/// store error and never a fabricated absence claim.
pub fn no_index_report() -> HistoryReport {
    HistoryReport {
        status: AnswerStatus::Unanswerable,
        bundles: Vec::new(),
        last_sync: None,
        coverage: Vec::new(),
        missing_conditions: vec!["no sync has committed to this home".to_string()],
        warnings: Vec::new(),
        truncated: false,
        dropped_bundles: 0,
        rows_inspected: 0,
    }
}

/// Answer `history` against the committed index. Read-only: the caller
/// opens the store read-only; this function only issues reads.
pub fn history(store: &GraphStore, query: &HistoryQuery<'_>) -> Result<HistoryReport, RuiError> {
    let mut inspected: u64 = 0;
    let mut missing: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut truncated = false;

    let state = store.source_state()?;
    let last_sync = state.as_ref().map(|s| s.checkpoint.clone());
    let coverage = store.coverage()?;
    inspected = inspected.saturating_add(coverage.len() as u64);

    // ---- resolve the finding -------------------------------------------
    let findings = store.current_nodes(NodeKind::Finding)?;
    inspected = inspected.saturating_add(findings.len() as u64);
    let matched: Vec<&Node> = findings
        .iter()
        .filter(|n| match &n.data {
            NodeData::Finding(f) => f.source_finding_key == query.finding,
            _ => false,
        })
        .collect();

    if matched.is_empty() {
        let status = if last_sync.is_none() {
            missing.push("no sync has committed to this home".to_string());
            AnswerStatus::Unanswerable
        } else if coverage.is_empty() {
            AnswerStatus::Unanswerable
        } else {
            // Coverage rows mean some records may never have reached us:
            // absence cannot be claimed (plan §8).
            missing.extend(coverage.iter().map(describe_coverage));
            AnswerStatus::Abstained
        };
        return Ok(HistoryReport {
            status,
            bundles: Vec::new(),
            last_sync,
            coverage,
            missing_conditions: missing,
            warnings,
            truncated: false,
            dropped_bundles: 0,
            rows_inspected: inspected,
        });
    }

    // ---- attempts bound to the finding ----------------------------------
    let finding_sids: HashSet<&str> = matched
        .iter()
        .map(|n| n.provenance.identity.source_id.as_str())
        .collect();
    let addresses = store.asserted_edges(EdgeKind::Addresses)?;
    inspected = inspected.saturating_add(addresses.len() as u64);

    // ADDRESSES edges pointing at a matched finding, latest link revision
    // each (asserted_edges already selected max revision per link record).
    // One attempt per remediation record; several edges could bind the
    // same attempt, so dedupe by attempt source_id.
    let mut attempt_sids: Vec<String> = Vec::new();
    let mut binding_for: HashMap<String, Edge> = HashMap::new();
    for edge in &addresses {
        let Some(to) = store.node_at(&edge.to)? else {
            continue;
        };
        inspected = inspected.saturating_add(1);
        if !finding_sids.contains(to.provenance.identity.source_id.as_str()) {
            continue;
        }
        let Some(from) = store.node_at(&edge.from)? else {
            continue;
        };
        inspected = inspected.saturating_add(1);
        let sid = from.provenance.identity.source_id.as_str().to_string();
        if binding_for.insert(sid.clone(), edge.clone()).is_none() {
            attempt_sids.push(sid);
        }
        if inspected >= MAX_ROWS_SCANNED {
            truncated = true;
            break;
        }
    }

    // ---- verification evidence per attempt ------------------------------
    let validates = store.asserted_edges(EdgeKind::Validates)?;
    let binding_links = store.link_rows(VERIFICATION_BINDING_RELATION)?;
    inspected = inspected
        .saturating_add(validates.len() as u64)
        .saturating_add(binding_links.len() as u64);

    // Latest binding link per link record id.
    let mut latest_link: HashMap<&str, &LinkRow> = HashMap::new();
    for link in &binding_links {
        latest_link
            .entry(link.source_id.as_str())
            .and_modify(|e| {
                if link.revision_seq > e.revision_seq {
                    *e = link;
                }
            })
            .or_insert(link);
    }

    // Coverage reason per scoped record (revision or link identity).
    let mut coverage_reason: HashMap<(&str, &str), &str> = HashMap::new();
    for cov in &coverage {
        if let CoverageScope::Revision {
            source_id,
            revision,
        } = &cov.scope
        {
            coverage_reason.insert((source_id.as_str(), revision.as_str()), cov.reason.as_str());
        }
    }

    let mut bundles: Vec<AttemptBundle> = Vec::new();
    for sid in attempt_sids {
        if inspected >= MAX_ROWS_SCANNED {
            truncated = true;
            break;
        }
        // The attempt's current revision; a retracted attempt is a
        // tombstone and disappears from current reads.
        let Some(attempt) = store.current_node(&sid)? else {
            continue;
        };
        inspected = inspected.saturating_add(1);
        let binding_edge = binding_for[&sid].clone();

        // Bound verifications: asserted VALIDATES edges ending at the
        // attempt. Edge provenance source_id is the emitting link record.
        let mut bound_link_ids: HashSet<&str> = HashSet::new();
        let mut verifications: Vec<VerificationBinding> = Vec::new();
        for edge in &validates {
            let Some(to) = store.node_at(&edge.to)? else {
                continue;
            };
            inspected = inspected.saturating_add(1);
            if to.provenance.identity.source_id.as_str() != sid {
                continue;
            }
            let link_sid = edge.provenance.identity.source_id.as_str();
            bound_link_ids.insert(link_sid);
            match store.node_at(&edge.from)? {
                Some(vertex) => {
                    inspected = inspected.saturating_add(1);
                    // Report the check's current revision; a retracted
                    // check retracts the validation fact.
                    let verif_sid = vertex.provenance.identity.source_id.as_str().to_string();
                    match store.current_node(&verif_sid)? {
                        Some(verification) => {
                            inspected = inspected.saturating_add(1);
                            verifications.push(VerificationBinding::Bound {
                                verification,
                                edge: edge.clone(),
                            });
                        }
                        None => missing.push(format!(
                            "verification {verif_sid} was retracted after validating {sid}"
                        )),
                    }
                }
                None => missing.push(format!(
                    "VALIDATES edge {} points at a verification vertex outside the index",
                    edge.id
                )),
            }
            if inspected >= MAX_ROWS_SCANNED {
                truncated = true;
                break;
            }
        }

        // Declared bindings without a VALIDATES edge: the link row is the
        // evidence and its coverage row carries the withheld reason.
        for link in latest_link.values() {
            if link.to_source_id != sid || bound_link_ids.contains(link.source_id.as_str()) {
                continue;
            }
            let verification = store.current_node(&link.from_source_id)?;
            inspected = inspected.saturating_add(1);
            let reason = coverage_reason
                .get(&(link.source_id.as_str(), link.revision.as_str()))
                .map(|r| (*r).to_string())
                .unwrap_or_else(|| {
                    "VALIDATES edge withheld: no coverage reason recorded".to_string()
                });
            missing.push(format!(
                "verification {} is declared against {sid} but unbound: {reason}",
                link.from_source_id
            ));
            verifications.push(VerificationBinding::Unbound {
                verification,
                link: (*link).clone(),
                reason,
            });
        }

        // Deterministic order: bound before unbound, then by the
        // verification's source_id (plan §8 ordering).
        verifications.sort_by(|a, b| {
            let key = |v: &VerificationBinding| match v {
                VerificationBinding::Bound { verification, .. } => (
                    0,
                    verification
                        .provenance
                        .identity
                        .source_id
                        .as_str()
                        .to_string(),
                ),
                VerificationBinding::Unbound { link, .. } => (1, link.from_source_id.clone()),
            };
            key(a).cmp(&key(b))
        });

        bundles.push(AttemptBundle {
            attempt,
            binding_edge,
            verifications,
        });
    }

    // ---- ordering, cap, status -------------------------------------------
    // Ordered attempts: source sequence first, then record id (plan §8).
    bundles.sort_by(|a, b| {
        let seq = |n: &Node| match &n.data {
            NodeData::Remediation(d) => d.sequence,
            _ => None,
        };
        let key = |b: &AttemptBundle| {
            (
                seq(&b.attempt).is_none(),
                seq(&b.attempt),
                b.attempt.provenance.identity.source_id.as_str().to_string(),
            )
        };
        key(a).cmp(&key(b))
    });
    let dropped = bundles.len().saturating_sub(query.limit) as u64;
    if dropped > 0 {
        truncated = true;
        bundles.truncate(query.limit);
    }

    // Coverage relevant to this query's scope: a history boundary could
    // hide earlier attempts; a revision-scope row on a record this answer
    // uses names a concrete gap. Artifact rows warn but the committed
    // facts still stand.
    let mut in_scope: BTreeSet<String> = finding_sids.iter().map(|s| (*s).to_string()).collect();
    for b in &bundles {
        in_scope.insert(b.attempt.provenance.identity.source_id.as_str().to_string());
        in_scope.insert(
            b.binding_edge
                .provenance
                .identity
                .source_id
                .as_str()
                .to_string(),
        );
        for v in &b.verifications {
            match v {
                VerificationBinding::Bound { verification, edge } => {
                    in_scope.insert(
                        verification
                            .provenance
                            .identity
                            .source_id
                            .as_str()
                            .to_string(),
                    );
                    in_scope.insert(edge.provenance.identity.source_id.as_str().to_string());
                }
                VerificationBinding::Unbound { link, .. } => {
                    in_scope.insert(link.source_id.clone());
                    in_scope.insert(link.from_source_id.clone());
                }
            }
        }
    }
    for cov in &coverage {
        match &cov.scope {
            CoverageScope::History { before_seq } => missing.push(format!(
                "retained history starts at change_seq {before_seq}; earlier attempts may exist"
            )),
            CoverageScope::Revision { source_id, .. } => {
                if in_scope.contains(source_id.as_str()) {
                    missing.push(describe_coverage(cov));
                }
            }
            CoverageScope::Artifact { artifact_id, .. } => warnings.push(format!(
                "artifact {artifact_id} not retrievable: {}",
                cov.reason
            )),
        }
    }

    // Attempts without any verification evidence are partial by contract.
    for b in &bundles {
        if b.verifications.is_empty() {
            missing.push(format!(
                "attempt {} has no recorded verification evidence",
                b.attempt.provenance.identity.source_id
            ));
        }
    }

    let status = if bundles.is_empty() {
        missing.push("no repair attempts are recorded for this finding".to_string());
        AnswerStatus::Incomplete
    } else if truncated || !missing.is_empty() {
        AnswerStatus::Incomplete
    } else {
        AnswerStatus::Answered
    };

    missing.sort();
    missing.dedup();
    warnings.sort();
    warnings.dedup();

    Ok(HistoryReport {
        status,
        bundles: bundles
            .iter()
            .map(serialize_bundle)
            .collect::<Result<_, _>>()?,
        last_sync,
        coverage,
        missing_conditions: missing,
        warnings,
        truncated,
        dropped_bundles: dropped,
        rows_inspected: inspected,
    })
}

/// Human-readable statement of one coverage row's impact.
fn describe_coverage(cov: &Coverage) -> String {
    let scope = match &cov.scope {
        CoverageScope::Revision {
            source_id,
            revision,
        } => {
            format!("{source_id}@{revision}")
        }
        CoverageScope::Artifact { artifact_id, .. } => artifact_id.clone(),
        CoverageScope::History { before_seq } => format!("history before seq {before_seq}"),
    };
    format!("{scope}: {}", cov.reason)
}

/// Serialize one attempt bundle: the attempt's current node revision, the
/// `ADDRESSES` edge that binds it, and its verification evidence — bound
/// checks with their `VALIDATES` edge, unbound declarations with their
/// ledger link row and withheld reason.
fn serialize_bundle(b: &AttemptBundle) -> Result<serde_json::Value, RuiError> {
    let verifications: Vec<serde_json::Value> = b
        .verifications
        .iter()
        .map(|v| match v {
            VerificationBinding::Bound { verification, edge } => {
                serde_json::json!({
                    "binding": "bound",
                    "verification": verification,
                    "edge": edge,
                })
            }
            VerificationBinding::Unbound {
                verification,
                link,
                reason,
            } => {
                serde_json::json!({
                    "binding": "unbound",
                    "verification": verification,
                    "link": {
                        "source_id": link.source_id,
                        "revision": link.revision,
                        "relation": link.relation,
                        "from": {"source_id": link.from_source_id, "revision": link.from_revision},
                        "to": {"source_id": link.to_source_id, "revision": link.to_revision},
                    },
                    "reason": reason,
                })
            }
        })
        .collect();
    serde_json::to_value(serde_json::json!({
        "attempt": b.attempt,
        "binding_edge": b.binding_edge,
        "verifications": verifications,
    }))
    .map_err(|e| RuiError::store(format!("serialize bundle: {e}")))
}

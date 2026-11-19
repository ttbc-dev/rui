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
    /// Bundle cap; the CLI enforces `1..=MAX_BUNDLES`. Callers below the
    /// CLI layer get `limit.max(1)` — a zero cap must not fabricate "no
    /// attempts recorded".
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
    /// record's declared `from` revision when still visible.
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
    /// Whether the binding enumeration for this attempt ran to completion.
    /// A bundle with empty `verifications` from a cut scan is an unknown
    /// observation, not a known absence. Not serialized.
    verifications_complete: bool,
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
    history_bounded(store, query, MAX_ROWS_SCANNED)
}

/// `history` with an explicit scan cap — the bounded-scan contract under
/// test. Production callers always use [`history`] / [`MAX_ROWS_SCANNED`].
#[doc(hidden)]
pub fn history_bounded(
    store: &GraphStore,
    query: &HistoryQuery<'_>,
    max_rows: u64,
) -> Result<HistoryReport, RuiError> {
    let mut inspected: u64 = 0;
    let mut missing: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    // `scan_truncated` is the bounded-scan cut; `truncated` (final) also
    // covers the bundle cap. Only the former may suppress a known-zero
    // or absence claim.
    let mut scan_truncated = false;

    let state = store.source_state()?;
    let last_sync = state.as_ref().map(|s| s.checkpoint.clone());
    let remaining = max_rows.saturating_sub(inspected);
    let (coverage, coverage_inspected, coverage_truncated) = store.coverage_bounded(remaining)?;
    inspected = inspected.saturating_add(coverage_inspected);
    scan_truncated |= coverage_truncated;

    // ---- resolve the finding -------------------------------------------
    let remaining = max_rows.saturating_sub(inspected);
    let (findings, findings_inspected, findings_truncated) =
        store.current_nodes_bounded(NodeKind::Finding, remaining)?;
    inspected = inspected.saturating_add(findings_inspected);
    scan_truncated |= findings_truncated;
    if inspected >= max_rows {
        scan_truncated = true;
    }
    let matched: Vec<&Node> = findings
        .iter()
        .filter(|n| match &n.data {
            NodeData::Finding(f) => f.source_finding_key == query.finding,
            _ => false,
        })
        .collect();

    if matched.is_empty() {
        // A cut before the finding was resolved is an incomplete
        // observation, not evidence of absence: never answer
        // `unanswerable`/`abstained` from a partial scan.
        if scan_truncated {
            missing.push("scan limit reached before all findings were examined".to_string());
            return Ok(HistoryReport {
                status: AnswerStatus::Incomplete,
                bundles: Vec::new(),
                last_sync,
                coverage,
                missing_conditions: missing,
                warnings,
                truncated: true,
                dropped_bundles: 0,
                rows_inspected: inspected,
            });
        }
        let status = if last_sync.is_none() {
            missing.push("no sync has committed to this home".to_string());
            AnswerStatus::Unanswerable
        } else {
            // Record-scope gaps (revision, history) mean some records may
            // never have reached us: absence cannot be claimed (plan §8).
            // Artifact gaps do not explain a missing finding record —
            // they surface as warnings, same as the resolved path.
            let mut record_gaps = false;
            for cov in &coverage {
                match &cov.scope {
                    CoverageScope::Artifact { artifact_id, .. } => warnings.push(format!(
                        "artifact {artifact_id} not retrievable: {}",
                        cov.reason
                    )),
                    _ => {
                        record_gaps = true;
                        missing.push(describe_coverage(cov));
                    }
                }
            }
            if record_gaps {
                AnswerStatus::Abstained
            } else {
                AnswerStatus::Unanswerable
            }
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
    if matched.len() > 1 {
        warnings.push(format!(
            "finding key `{}` matched {} finding records",
            query.finding,
            matched.len()
        ));
    }

    // ---- attempts bound to the finding ----------------------------------
    let finding_sids: HashSet<&str> = matched
        .iter()
        .map(|n| n.provenance.identity.source_id.as_str())
        .collect();
    let remaining = max_rows.saturating_sub(inspected);
    let (addresses, addresses_inspected, addresses_truncated) =
        store.asserted_edges_bounded(EdgeKind::Addresses, remaining)?;
    inspected = inspected.saturating_add(addresses_inspected);
    scan_truncated |= addresses_truncated;

    // ADDRESSES edges pointing at a matched finding; asserted_edges
    // already kept only the edges of each link record's latest ledger
    // revision. One attempt per remediation record; several edges could
    // bind the same attempt, so dedupe by attempt source_id.
    let mut attempt_sids: Vec<String> = Vec::new();
    let mut binding_for: HashMap<String, Edge> = HashMap::new();
    for edge in &addresses {
        if inspected >= max_rows {
            scan_truncated = true;
            break;
        }
        let to = store.node_at(&edge.to)?;
        inspected = inspected.saturating_add(1);
        let Some(to) = to else {
            continue;
        };
        if !finding_sids.contains(to.provenance.identity.source_id.as_str()) {
            continue;
        }
        if inspected >= max_rows {
            scan_truncated = true;
            break;
        }
        let from = store.node_at(&edge.from)?;
        inspected = inspected.saturating_add(1);
        let Some(from) = from else {
            continue;
        };
        let sid = from.provenance.identity.source_id.as_str().to_string();
        if binding_for.insert(sid.clone(), edge.clone()).is_none() {
            attempt_sids.push(sid);
        }
    }
    if inspected >= max_rows {
        scan_truncated = true;
    }

    // ---- verification evidence per attempt ------------------------------
    let remaining = max_rows.saturating_sub(inspected);
    let (validates, validates_inspected, validates_truncated) =
        store.asserted_edges_bounded(EdgeKind::Validates, remaining)?;
    inspected = inspected.saturating_add(validates_inspected);
    scan_truncated |= validates_truncated;
    let remaining = max_rows.saturating_sub(inspected);
    let (binding_links, links_inspected, links_truncated) =
        store.link_rows_bounded(VERIFICATION_BINDING_RELATION, remaining)?;
    inspected = inspected.saturating_add(links_inspected);
    scan_truncated |= links_truncated;
    if inspected >= max_rows {
        scan_truncated = true;
    }

    // Index each VALIDATES edge by the attempt record it ends at — once.
    // A scan cut short leaves bound-link attribution incomplete, so the
    // unbound pass below must not guess from a partial index.
    let mut validates_for: HashMap<String, Vec<&Edge>> = HashMap::new();
    let mut binding_scan_incomplete = validates_truncated || links_truncated;
    for edge in &validates {
        if inspected >= max_rows {
            scan_truncated = true;
            binding_scan_incomplete = true;
            break;
        }
        let to = store.node_at(&edge.to)?;
        inspected = inspected.saturating_add(1);
        let Some(to) = to else {
            continue;
        };
        validates_for
            .entry(to.provenance.identity.source_id.as_str().to_string())
            .or_default()
            .push(edge);
    }

    // Latest binding link per link record id. A tombstone latest revision
    // means the record retracted its declaration — it is evidence of a
    // withdrawn binding, never a "declared but unbound" one.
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
    let retracted_links: Vec<&LinkRow> = latest_link
        .values()
        .filter(|l| l.tombstone)
        .copied()
        .collect();
    latest_link.retain(|_, l| !l.tombstone);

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
    let total_attempts = attempt_sids.len();
    let mut evaluated = 0usize;
    for sid in attempt_sids {
        if inspected >= max_rows {
            scan_truncated = true;
            break;
        }
        evaluated += 1;
        let binding_edge = binding_for[&sid].clone();
        // The ADDRESSES edge binds this exact attempt revision — report
        // it, not whatever revision is current now. A retracted attempt
        // is a tombstone and disappears from current reads.
        let attempt = store.node_at(&binding_edge.from)?;
        inspected = inspected.saturating_add(1);
        let Some(attempt) = attempt else {
            continue;
        };
        // Snapshot of whether the binding observation was complete when
        // this attempt's enumeration started: a cut during this attempt
        // (or a globally truncated index) leaves the empty result
        // unknown, while an earlier complete observation stays complete.
        let complete_at_start = !binding_scan_incomplete;

        // Bound verifications: asserted VALIDATES edges ending at the
        // attempt. Edge provenance source_id is the emitting link record.
        let mut bound_link_ids: HashSet<&str> = HashSet::new();
        let mut verifications: Vec<VerificationBinding> = Vec::new();
        for edge in validates_for.get(&sid).into_iter().flatten() {
            if inspected >= max_rows {
                scan_truncated = true;
                binding_scan_incomplete = true;
                break;
            }
            bound_link_ids.insert(edge.provenance.identity.source_id.as_str());
            let from = store.node_at(&edge.from)?;
            inspected = inspected.saturating_add(1);
            match from {
                Some(vertex) => {
                    // The edge binds this exact check revision — report
                    // it, never the record's current revision (plan §8:
                    // no rebinding a corrected check to an old edge).
                    // The current-revision read only detects a later
                    // tombstone, which retracts the validation fact.
                    let verif_sid = vertex.provenance.identity.source_id.as_str().to_string();
                    if inspected >= max_rows {
                        scan_truncated = true;
                        binding_scan_incomplete = true;
                        break;
                    }
                    let current = store.current_node(&verif_sid)?;
                    inspected = inspected.saturating_add(1);
                    match current {
                        Some(_) => {
                            verifications.push(VerificationBinding::Bound {
                                verification: vertex,
                                edge: (*edge).clone(),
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
        }

        // A retracted binding is evidence too: warn rather than report
        // the check as bound or the declaration as unbound.
        for link in &retracted_links {
            if link.to_source_id == sid {
                warnings.push(format!(
                    "verification binding {} ({} -> {}) was retracted at {}",
                    link.source_id, link.from_source_id, link.to_source_id, link.revision
                ));
            }
        }

        // Declared bindings without a VALIDATES edge: the link row is the
        // evidence and its coverage row carries the withheld reason. When
        // the binding scan was cut short, bound-link attribution is
        // incomplete and unbound resolution would guess — abstain per
        // attempt instead of reporting a false declaration.
        if binding_scan_incomplete {
            missing
                .push("scan limit reached before all verification bindings resolved".to_string());
        } else {
            for link in latest_link.values() {
                if link.to_source_id != sid || bound_link_ids.contains(link.source_id.as_str()) {
                    continue;
                }
                if inspected >= max_rows {
                    scan_truncated = true;
                    binding_scan_incomplete = true;
                    missing.push(
                        "scan limit reached before all verification bindings resolved".to_string(),
                    );
                    break;
                }
                let verification =
                    store.node_revision(&link.from_source_id, &link.from_revision)?;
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
            verifications_complete: complete_at_start && !binding_scan_incomplete,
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
    // Attempts the scan cap cut off are honest missing evidence — they are
    // not "dropped by limit" but they must not look answered either.
    if evaluated < total_attempts {
        missing.push(format!(
            "scan limit reached before {} attempt(s) were evaluated",
            total_attempts - evaluated
        ));
    } else if scan_truncated && total_attempts == 0 {
        // The scan stopped before attempts could be resolved at all: the
        // empty set is unknown, not a known zero.
        missing.push("scan limit reached before repair attempts were resolved".to_string());
    }
    if scan_truncated && !missing.iter().any(|m| m.contains("scan limit reached")) {
        // Any other cut (an apportioned edge/binding scan) is still an
        // incomplete observation; name it so the answer never looks
        // complete.
        missing.push("scan limit reached before the answer could be completed".to_string());
    }

    let mut truncated = scan_truncated;
    let limit = query.limit.clamp(1, MAX_BUNDLES);
    let dropped = bundles.len().saturating_sub(limit) as u64;
    if dropped > 0 {
        truncated = true;
        bundles.truncate(limit);
    }

    // Coverage relevant to this query's scope: a history boundary could
    // hide earlier attempts; a revision-scope row on a (record, revision)
    // this answer actually uses names a concrete gap — an unrelated older
    // revision of a scoped record does not. Artifact rows warn but the
    // committed facts still stand.
    let pair = |i: &crate::model::SourceIdentity| {
        (
            i.source_id.as_str().to_string(),
            i.revision.as_str().to_string(),
        )
    };
    let mut in_scope: BTreeSet<(String, String)> = matched
        .iter()
        .map(|n| pair(&n.provenance.identity))
        .collect();
    for b in &bundles {
        in_scope.insert(pair(&b.attempt.provenance.identity));
        in_scope.insert(pair(&b.binding_edge.provenance.identity));
        for v in &b.verifications {
            match v {
                VerificationBinding::Bound { verification, edge } => {
                    in_scope.insert(pair(&verification.provenance.identity));
                    in_scope.insert(pair(&edge.provenance.identity));
                }
                VerificationBinding::Unbound {
                    verification, link, ..
                } => {
                    in_scope.insert((link.source_id.clone(), link.revision.clone()));
                    in_scope.insert((link.from_source_id.clone(), link.from_revision.clone()));
                    in_scope.insert((link.to_source_id.clone(), link.to_revision.clone()));
                    if let Some(v) = verification {
                        in_scope.insert(pair(&v.provenance.identity));
                    }
                }
            }
        }
    }
    for cov in &coverage {
        match &cov.scope {
            CoverageScope::History { before_seq } => missing.push(format!(
                "retained history starts at change_seq {before_seq}; earlier attempts may exist"
            )),
            CoverageScope::Revision {
                source_id,
                revision,
            } => {
                let key = (
                    source_id.as_str().to_string(),
                    revision.as_str().to_string(),
                );
                if in_scope.contains(&key) {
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
    // Only a completed observation may claim a known zero: when the
    // binding scan was cut, the attempt carries its own scan-limit
    // condition instead and must never be reported as having no evidence.
    for b in &bundles {
        if b.verifications.is_empty() && b.verifications_complete {
            missing.push(format!(
                "attempt {} has no recorded verification evidence",
                b.attempt.provenance.identity.source_id
            ));
        }
    }

    let status = if bundles.is_empty() {
        if total_attempts == 0 && !scan_truncated {
            missing.push("no repair attempts are recorded for this finding".to_string());
        } else if total_attempts > 0 && !scan_truncated {
            // Attempts exist in the ledger but none has a current
            // revision — retracted, not absent.
            missing.push(format!(
                "{total_attempts} recorded attempt(s) have no current revision"
            ));
        }
        // A scan-truncated empty result carries its own scan-limit
        // condition above; never claim the attempts absent.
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
    Ok(serde_json::json!({
        "attempt": b.attempt,
        "binding_edge": b.binding_edge,
        "verifications": verifications,
    }))
}

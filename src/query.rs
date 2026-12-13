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
use crate::model::{
    Assertion, AssertionKind, Coverage, CoverageScope, Edge, EdgeKind, Locator, Node, NodeData,
    NodeKind,
};
use crate::output::{AnswerStatus, RuiError};
use crate::protocol::sha256;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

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
    /// Bundles dropped by the result `--limit` only — a scan-limit
    /// truncation is reported by `truncated` + conditions, not here.
    pub dropped_bundles: u64,
    pub rows_inspected: u64,
}

/// One attempt's verification evidence.
#[derive(Debug, Clone)]
enum VerificationBinding {
    /// An asserted `VALIDATES` edge exists: the check ran against the
    /// attempt's result head.
    Bound { verification: Node, edge: Edge },
    /// The source declared the binding but `tested_head == result_head`
    /// could not be confirmed, so no `VALIDATES` edge was written. The
    /// link record itself is the evidence; `verification` is the check
    /// record at the revision the declaration names, when still held.
    Unbound {
        verification: Option<Node>,
        link: LinkRow,
        reason: String,
    },
}

/// One ordered repair attempt and its verification evidence.
#[derive(Debug)]
struct AttemptBundle {
    /// The finding node this bundle reports — the revision the binding
    /// edge resolved to for `history`; the matched current revision for
    /// `recall` (the edge still carries the bound revision).
    finding: Node,
    /// The attempt revision the binding edge was written against.
    attempt: Node,
    binding_edge: Edge,
    verifications: Vec<VerificationBinding>,
    /// Whether the binding enumeration for this attempt ran to
    /// completion. A bundle with empty `verifications` from a cut scan
    /// is an unknown observation, not a known absence. Not serialized.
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
    let mut truncated = false;

    let state = store.source_state()?;
    let last_sync = state.as_ref().map(|s| s.checkpoint.clone());
    let remaining = max_rows.saturating_sub(inspected);
    let (coverage, coverage_inspected, coverage_truncated) = store.coverage_bounded(remaining)?;
    inspected = inspected.saturating_add(coverage_inspected);
    let mut scan_truncated = coverage_truncated;

    // ---- resolve the finding -------------------------------------------
    let remaining = max_rows.saturating_sub(inspected);
    let (findings, findings_inspected, findings_truncated) =
        store.current_nodes_bounded(NodeKind::Finding, remaining)?;
    inspected = inspected.saturating_add(findings_inspected);
    scan_truncated |= findings_truncated;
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
    if scan_truncated {
        truncated = true;
        missing.push("scan limit reached while loading coverage and findings".to_string());
    }

    // ---- attempts bound to the finding ----------------------------------
    let section = attempt_evidence(
        store,
        &matched,
        &coverage,
        inspected,
        max_rows,
        Some(query.limit),
    )?;
    let AttemptSection {
        bundles,
        missing: section_missing,
        warnings: section_warnings,
        truncated: section_truncated,
        dropped,
        total_attempts,
        findings_with_attempts: _,
        binding_edges_complete: _,
        inspected: section_inspected,
    } = section;
    missing.extend(section_missing);
    warnings.extend(section_warnings);
    truncated |= section_truncated;
    inspected = section_inspected;

    // Coverage relevant to this query's scope plus the
    // no-verification-evidence notes; both callers share the rule.
    evidence_notes(&matched, &bundles, &coverage, &mut missing, &mut warnings);

    let status = if bundles.is_empty() {
        if total_attempts == 0 && !truncated {
            missing.push("no repair attempts are recorded for this finding".to_string());
        } else if total_attempts > 0 && !truncated {
            // Attempts exist in the ledger but none has a current
            // revision — retracted, not absent.
            missing.push(format!(
                "{total_attempts} recorded attempt(s) have no current revision"
            ));
        }
        // A scan-truncated empty result is already explained by the
        // scan-limit missing above; never claim the attempts absent.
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

/// The attempt/verification evidence over a set of matched findings —
/// the shared machinery behind `history` and `recall` (INV: every bundle
/// traces to stored nodes, edges, ledger rows and coverage).
struct AttemptSection {
    bundles: Vec<AttemptBundle>,
    missing: Vec<String>,
    warnings: Vec<String>,
    truncated: bool,
    dropped: u64,
    total_attempts: usize,
    /// Matched findings at least one asserted ADDRESSES edge resolves to
    /// — a grounded match with none has no attempt evidence at all.
    /// Meaningful only when `binding_edges_complete` is true.
    findings_with_attempts: HashSet<String>,
    /// False when the scan cap cut the binding-edge pass short: absence
    /// claims derived from `findings_with_attempts` would then guess.
    binding_edges_complete: bool,
    inspected: u64,
}

/// Collect the repair attempts bound to `matched` findings through
/// asserted `ADDRESSES` edges, their `VALIDATES` evidence, and the
/// declared-but-unbound verification bindings — under the shared
/// bounded-scan budget. `limit: None` collects every bundle uncapped
/// (recall applies its own cap after §8 sorting).
fn attempt_evidence(
    store: &GraphStore,
    matched: &[&Node],
    coverage: &[Coverage],
    mut inspected: u64,
    max_rows: u64,
    limit: Option<usize>,
) -> Result<AttemptSection, RuiError> {
    let mut missing: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut truncated = false;
    let finding_sids: HashSet<&str> = matched
        .iter()
        .map(|n| n.provenance.identity.source_id.as_str())
        .collect();
    let remaining = max_rows.saturating_sub(inspected);
    let (addresses, addresses_inspected, addresses_truncated) =
        store.asserted_edges_bounded(EdgeKind::Addresses, remaining)?;
    inspected = inspected.saturating_add(addresses_inspected);
    truncated |= addresses_truncated;
    // A cut edge pass leaves `findings_with_attempts` partial: recall
    // must not derive "no recorded repair attempts" from it.
    let mut binding_edges_complete = !addresses_truncated;

    // ADDRESSES edges pointing at a matched finding; asserted_edges
    // already kept only the edges of each link record's latest ledger
    // revision. An attempt can address several findings (a work-level
    // relation fans out), so evidence is collected per (attempt,
    // finding) pair — every grounded match keeps its own bundle.
    let mut attempt_order: Vec<String> = Vec::new();
    let mut seen_attempts: HashSet<String> = HashSet::new();
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    let mut bindings: HashMap<String, Vec<(Node, Node, Edge)>> = HashMap::new();
    let mut findings_with_attempts: HashSet<String> = HashSet::new();
    for edge in &addresses {
        if inspected >= max_rows {
            truncated = true;
            binding_edges_complete = false;
            missing.push("scan limit reached while resolving binding edges".to_string());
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
            truncated = true;
            binding_edges_complete = false;
            missing.push("scan limit reached while resolving binding edges".to_string());
            break;
        }
        let from = store.node_at(&edge.from)?;
        inspected = inspected.saturating_add(1);
        let Some(from) = from else {
            continue;
        };
        let attempt_sid = from.provenance.identity.source_id.as_str().to_string();
        let finding_sid = to.provenance.identity.source_id.as_str().to_string();
        findings_with_attempts.insert(finding_sid.clone());
        if seen_pairs.insert((attempt_sid.clone(), finding_sid)) {
            bindings.entry(attempt_sid.clone()).or_default().push((
                to.clone(),
                from.clone(),
                edge.clone(),
            ));
        }
        if seen_attempts.insert(attempt_sid.clone()) {
            attempt_order.push(attempt_sid);
        }
    }
    if inspected >= max_rows {
        truncated = true;
        binding_edges_complete = false;
    }

    // ---- verification evidence per attempt ------------------------------
    let remaining = max_rows.saturating_sub(inspected);
    let (validates, validates_inspected, validates_truncated) =
        store.asserted_edges_bounded(EdgeKind::Validates, remaining)?;
    inspected = inspected.saturating_add(validates_inspected);
    truncated |= validates_truncated;
    let remaining = max_rows.saturating_sub(inspected);
    let (binding_links, links_inspected, links_truncated) =
        store.link_rows_bounded(VERIFICATION_BINDING_RELATION, remaining)?;
    inspected = inspected.saturating_add(links_inspected);
    truncated |= links_truncated;

    // Index each VALIDATES edge by the attempt record it ends at — once.
    // A scan cut short leaves bound-link attribution incomplete, so the
    // unbound pass below must not guess from a partial index.
    let mut validates_for: HashMap<String, Vec<&Edge>> = HashMap::new();
    // A bounded read that hit its row cap leaves the index partial: the
    // unbound pass must not guess from it.
    let mut binding_scan_incomplete = validates_truncated || links_truncated;
    for edge in &validates {
        if inspected >= max_rows {
            truncated = true;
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
    for cov in coverage {
        if let CoverageScope::Revision {
            source_id,
            revision,
        } = &cov.scope
        {
            coverage_reason.insert((source_id.as_str(), revision.as_str()), cov.reason.as_str());
        }
    }

    let mut bundles: Vec<AttemptBundle> = Vec::new();
    let total_attempts = attempt_order.len();
    let mut evaluated = 0usize;
    for sid in attempt_order {
        if inspected >= max_rows {
            truncated = true;
            break;
        }
        evaluated += 1;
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
                truncated = true;
                binding_scan_incomplete = true;
                break;
            }
            bound_link_ids.insert(edge.provenance.identity.source_id.as_str());
            let from = store.node_at(&edge.from)?;
            inspected = inspected.saturating_add(1);
            match from {
                Some(vertex) => {
                    // Report the check revision the edge bound; the
                    // current read only detects a retracted record.
                    let verif_sid = vertex.provenance.identity.source_id.as_str().to_string();
                    if inspected >= max_rows {
                        truncated = true;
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
                    truncated = true;
                    binding_scan_incomplete = true;
                    missing.push(
                        "scan limit reached before all verification bindings resolved".to_string(),
                    );
                    break;
                }
                // The declared binding names an exact check revision —
                // report that revision, not whatever is current now.
                let verification =
                    store.node_revision(&link.from_source_id, link.from_revision.as_str())?;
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

        // One bundle per (attempt, finding) pair: an attempt that
        // addresses several matched findings surfaces under each. The
        // attempt/finding nodes are the revisions the binding edge was
        // written against — the provenance the edge actually asserts.
        for (finding, attempt, binding_edge) in bindings.remove(&sid).unwrap_or_default() {
            bundles.push(AttemptBundle {
                finding,
                attempt,
                binding_edge,
                verifications: verifications.clone(),
                verifications_complete: complete_at_start && !binding_scan_incomplete,
            });
        }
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
                b.finding.provenance.identity.source_id.as_str().to_string(),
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
    } else if truncated && total_attempts == 0 {
        // The scan stopped before attempts could be resolved at all: the
        // empty set is unknown, not a known zero.
        missing.push("scan limit reached before repair attempts were resolved".to_string());
    }
    if truncated && !missing.iter().any(|m| m.contains("scan limit reached")) {
        // Any other cut (an apportioned edge/binding scan) is still an
        // incomplete observation; name it so the answer never looks
        // complete.
        missing.push("scan limit reached before the answer could be completed".to_string());
    }

    let mut dropped = 0u64;
    if let Some(limit) = limit {
        let limit = limit.clamp(1, MAX_BUNDLES);
        dropped = bundles.len().saturating_sub(limit) as u64;
        if dropped > 0 {
            truncated = true;
            bundles.truncate(limit);
        }
    }

    Ok(AttemptSection {
        bundles,
        missing,
        warnings,
        truncated,
        dropped,
        total_attempts,
        findings_with_attempts,
        binding_edges_complete,
        inspected,
    })
}

/// Push the coverage rows relevant to this answer's scope plus the
/// per-attempt "no recorded verification evidence" notes — shared by
/// `history` and `recall`.
fn evidence_notes(
    matched: &[&Node],
    bundles: &[AttemptBundle],
    coverage: &[Coverage],
    missing: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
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
    for b in bundles {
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
    for cov in coverage {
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

    // Attempts without any verification evidence are partial by contract
    // — but only when the enumeration actually completed; a cut scan
    // leaves the absence unknown, not known-zero.
    for b in bundles {
        if b.verifications.is_empty() && b.verifications_complete {
            missing.push(format!(
                "attempt {} has no recorded verification evidence",
                b.attempt.provenance.identity.source_id
            ));
        }
    }
}

/// `recall` match target: exactly one of `--invariant` / `--category`
/// (the CLI enforces the exclusivity; the enum keeps the library API
/// honest too).
pub enum RecallTarget<'a> {
    /// Match findings whose asserted `VIOLATES` edge binds a revision of
    /// a current invariant record declaring this `invariant_id`.
    Invariant(&'a str),
    /// Match findings whose declared `category` equals this value.
    Category(&'a str),
}

/// One `recall` request.
pub struct RecallQuery<'a> {
    pub target: RecallTarget<'a>,
    /// Bundle cap; the CLI enforces `1..=MAX_BUNDLES`.
    pub limit: usize,
}

/// The `recall` answer shares the §8 envelope shape with `history`.
pub type RecallReport = HistoryReport;

/// The report for a home whose store has never committed.
pub fn no_index_recall() -> RecallReport {
    no_index_report()
}

/// Answer `recall` against the committed index. Read-only.
pub fn recall(store: &GraphStore, query: &RecallQuery<'_>) -> Result<RecallReport, RuiError> {
    recall_bounded(store, query, MAX_ROWS_SCANNED)
}

/// `recall` with an explicit scan cap — see [`history_bounded`].
#[doc(hidden)]
pub fn recall_bounded(
    store: &GraphStore,
    query: &RecallQuery<'_>,
    max_rows: u64,
) -> Result<RecallReport, RuiError> {
    let mut inspected: u64 = 0;
    let mut missing: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut truncated = false;

    let state = store.source_state()?;
    let last_sync = state.as_ref().map(|s| s.checkpoint.clone());
    let remaining = max_rows.saturating_sub(inspected);
    let (coverage, coverage_inspected, coverage_truncated) = store.coverage_bounded(remaining)?;
    inspected = inspected.saturating_add(coverage_inspected);
    let mut scan_truncated = coverage_truncated;

    let remaining = max_rows.saturating_sub(inspected);
    let (findings, findings_inspected, findings_truncated) =
        store.current_nodes_bounded(NodeKind::Finding, remaining)?;
    inspected = inspected.saturating_add(findings_inspected);
    scan_truncated |= findings_truncated;

    // Grounding rules (INV-003): a match may rest only on committed
    // evidence asserted by observed/source_claim. model_interpretation
    // never grounds; human_inference grounds but is rendered as
    // inference on the bundle.
    let grounding = |a: &Assertion| match a {
        Assertion::ModelInterpretation { .. } => AssertionKind::ModelInterpretation,
        Assertion::HumanInference { .. } => AssertionKind::HumanInference,
        _ => AssertionKind::Observed,
    };
    let mut inference: HashMap<String, bool> = HashMap::new();
    // matched sids -> the current finding node; interpretation-only
    // candidates are counted for an honest exclusion note.
    let mut matched_sids: Vec<String> = Vec::new();
    let mut interpretation_only = 0usize;
    let mut anchor_absent = false;
    // An anchor that exists only as model interpretation abstains too,
    // but it is not a "candidate match" — keep it out of that count.
    let mut anchor_interpreted = false;
    // Current revision per finding sid: a grounding edge must bind that
    // exact revision — an edge written against a superseded revision
    // asserts nothing about the record as it stands.
    let finding_revs: HashMap<&str, &str> = findings
        .iter()
        .map(|n| {
            (
                n.provenance.identity.source_id.as_str(),
                n.provenance.identity.revision.as_str(),
            )
        })
        .collect();
    // Invariant-side candidates grounded only by model-interpretation
    // edges — counted as exclusions only when no other edge grounds
    // the same finding.
    let mut mi_edge_sids: HashSet<String> = HashSet::new();
    // The grounding edge per matched finding, surfaced on the bundle so
    // the match claim stays traceable to its evidence.
    let mut grounding_edges: HashMap<String, Edge> = HashMap::new();
    let match_kind = match query.target {
        RecallTarget::Invariant(_) => "invariant",
        RecallTarget::Category(_) => "category",
    };

    match query.target {
        RecallTarget::Invariant(invariant_id) => {
            let remaining = max_rows.saturating_sub(inspected);
            let (invariants, invariants_inspected, invariants_truncated) =
                store.current_nodes_bounded(NodeKind::Invariant, remaining)?;
            inspected = inspected.saturating_add(invariants_inspected);
            scan_truncated |= invariants_truncated;
            // Anchor identity is (source_id, revision): an edge written
            // against an older invariant revision is not a match for the
            // current anchor — endpoints bind the revision they saw.
            let mut anchors: HashMap<String, String> = HashMap::new();
            let mut interpreted_anchor = false;
            for n in &invariants {
                let NodeData::Invariant(d) = &n.data else {
                    continue;
                };
                if d.invariant_id.as_str() != invariant_id {
                    continue;
                }
                match grounding(&n.provenance.assertion) {
                    AssertionKind::ModelInterpretation => interpreted_anchor = true,
                    k => {
                        if k == AssertionKind::HumanInference {
                            warnings.push(format!(
                                "invariant {} rests on human inference",
                                n.provenance.identity.source_id
                            ));
                        }
                        anchors.insert(
                            n.provenance.identity.source_id.as_str().to_string(),
                            n.provenance.identity.revision.as_str().to_string(),
                        );
                    }
                }
            }
            if anchors.is_empty() {
                if interpreted_anchor {
                    // The id exists only as model interpretation: we can
                    // neither confirm the anchor nor rule it out.
                    missing.push(format!(
                        "invariant `{invariant_id}` exists only as model interpretation and cannot ground a match"
                    ));
                    anchor_interpreted = true;
                }
                anchor_absent = true;
            } else {
                let remaining = max_rows.saturating_sub(inspected);
                let (edges, edges_inspected, edges_truncated) =
                    store.asserted_edges_bounded(EdgeKind::Violates, remaining)?;
                inspected = inspected.saturating_add(edges_inspected);
                scan_truncated |= edges_truncated;
                for edge in &edges {
                    if inspected >= max_rows {
                        truncated = true;
                        missing
                            .push("scan limit reached while resolving violates edges".to_string());
                        break;
                    }
                    let Some(to) = store.node_at(&edge.to)? else {
                        continue;
                    };
                    inspected = inspected.saturating_add(1);
                    if anchors
                        .get(to.provenance.identity.source_id.as_str())
                        .map(String::as_str)
                        != Some(to.provenance.identity.revision.as_str())
                    {
                        continue;
                    }
                    let Some(from) = store.node_at(&edge.from)? else {
                        continue;
                    };
                    inspected = inspected.saturating_add(1);
                    let sid = from.provenance.identity.source_id.as_str().to_string();
                    // The edge must bind the finding's current revision:
                    // endpoints name the revision they were written
                    // against, and a corrected record is not the record
                    // the edge asserted about.
                    if finding_revs.get(sid.as_str()).copied()
                        != Some(from.provenance.identity.revision.as_str())
                    {
                        continue;
                    }
                    match grounding(&edge.provenance.assertion) {
                        AssertionKind::ModelInterpretation => {
                            mi_edge_sids.insert(sid);
                            continue;
                        }
                        AssertionKind::HumanInference => {
                            inference.insert(sid.clone(), true);
                        }
                        _ => {}
                    }
                    if !matched_sids.contains(&sid) {
                        matched_sids.push(sid.clone());
                        grounding_edges.entry(sid).or_insert_with(|| edge.clone());
                    }
                }
            }
        }
        RecallTarget::Category(category) => {
            // The node scan above was monolithic, so per-element
            // evaluation costs nothing — an early break would only fake
            // partial exploration and turn real matches into a false
            // abstain. Over-budget scans are flagged after matching.
            let mut uncategorized = 0usize;
            for n in &findings {
                let NodeData::Finding(f) = &n.data else {
                    continue;
                };
                match &f.category {
                    None => uncategorized += 1,
                    Some(c) if c.as_str() == category => {
                        let sid = n.provenance.identity.source_id.as_str().to_string();
                        match grounding(&n.provenance.assertion) {
                            AssertionKind::ModelInterpretation => interpretation_only += 1,
                            AssertionKind::HumanInference => {
                                inference.insert(sid.clone(), true);
                                matched_sids.push(sid);
                            }
                            _ => matched_sids.push(sid),
                        }
                    }
                    _ => {}
                }
            }
            if uncategorized > 0 {
                missing.push(format!(
                    "{uncategorized} finding record(s) declare no category and cannot be excluded"
                ));
            }
        }
    }

    // Bounded reads that hit their row cap leave partial collections:
    // matches may be missing, so the answer can never claim completeness.
    if scan_truncated {
        truncated = true;
        missing.push("scan limit reached while scanning the committed index".to_string());
    }

    // The monolithic scans cannot page: when they pushed the row count
    // past the exploration bound, say so rather than pretend the bound
    // held (the count itself is the honest evidence).
    if inspected > max_rows {
        truncated = true;
        missing.push(format!(
            "scan budget {max_rows} rows exceeded during matching: {inspected} rows inspected"
        ));
    }

    // Findings whose own record is model interpretation can never ground
    // a match either — but exclusions must be attributed honestly: a
    // matched sid with no current finding node was retracted, not
    // interpretation-grounded. Iterate `findings` (deterministically
    // sid-sorted), not the match order.
    let matched_set: HashSet<&str> = matched_sids.iter().map(String::as_str).collect();
    // A finding reached only through model-interpretation edges is an
    // exclusion; one also grounded by an observed/inferred edge is a
    // match — the interpretation edge does not double-count it.
    interpretation_only += mi_edge_sids
        .iter()
        .filter(|s| !matched_set.contains(s.as_str()))
        .count();
    let mut matched: Vec<&Node> = Vec::new();
    let mut resolved = 0usize;
    for n in &findings {
        let sid = n.provenance.identity.source_id.as_str();
        if !matched_set.contains(sid) {
            continue;
        }
        resolved += 1;
        match grounding(&n.provenance.assertion) {
            AssertionKind::ModelInterpretation => interpretation_only += 1,
            AssertionKind::HumanInference => {
                inference.insert(sid.to_string(), true);
                matched.push(n);
            }
            _ => matched.push(n),
        }
    }
    let no_current = matched_set.len() - resolved;
    if no_current > 0 {
        missing.push(format!(
            "{no_current} matched finding record(s) have no current revision — likely retracted"
        ));
    }
    if interpretation_only > 0 {
        missing.push(format!(
            "{interpretation_only} candidate match(es) rest on model interpretation and cannot ground an answer"
        ));
    }
    // Deterministic match order: source sequence, then stable id.
    matched.sort_by(|a, b| {
        a.provenance.source_seq.cmp(&b.provenance.source_seq).then(
            a.provenance
                .identity
                .source_id
                .as_str()
                .cmp(b.provenance.identity.source_id.as_str()),
        )
    });

    if matched.is_empty() {
        // Same absence semantics as history: record-scope coverage gaps
        // mean some evidence may never have reached us, so a gap always
        // surfaces as a missing condition (artifact gaps warn); they
        // never conclude absence (plan §8).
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
        let status = if truncated {
            // The matching scan exceeded its bound — an empty result is
            // an incomplete observation, not evidence of absence
            // (plan §8; same rule as history's truncated empty path).
            AnswerStatus::Incomplete
        } else if last_sync.is_none() {
            // No sync has ever committed to this home: there is no
            // evidence base to be absent from.
            missing.push("no sync has committed to this home".to_string());
            AnswerStatus::Unanswerable
        } else if anchor_absent {
            if record_gaps || interpretation_only > 0 || anchor_interpreted {
                AnswerStatus::Abstained
            } else {
                AnswerStatus::Unanswerable
            }
        } else {
            // The anchor/category is in scope but nothing grounds a
            // match — honest abstention, never an error shaped as an
            // answer. Declared gaps and a bounded scan stay visible in
            // the conditions above.
            AnswerStatus::Abstained
        };
        return Ok(HistoryReport {
            status,
            bundles: Vec::new(),
            last_sync,
            coverage,
            missing_conditions: missing,
            warnings,
            truncated,
            dropped_bundles: 0,
            rows_inspected: inspected,
        });
    }

    // The §8 order is match-kind → finding (source seq, stable id) →
    // attempt — so the recall cap must drop the tail of THAT order, not
    // of the attempt-primary order inside attempt_evidence. Collect
    // uncapped (None skips the internal cap), sort, then drop.
    let section = attempt_evidence(store, &matched, &coverage, inspected, max_rows, None)?;
    let AttemptSection {
        mut bundles,
        missing: section_missing,
        warnings: section_warnings,
        truncated: section_truncated,
        dropped: _,
        total_attempts,
        findings_with_attempts,
        binding_edges_complete,
        inspected: section_inspected,
    } = section;
    missing.extend(section_missing);
    warnings.extend(section_warnings);
    truncated |= section_truncated;
    inspected = section_inspected;

    // `match`/`inference` annotate the matched current revision, so the
    // bundle's finding must be that same node — not the older revision
    // an ADDRESSES edge happened to bind (the edge itself still carries
    // the bound revision in `binding_edge`).
    let matched_by_sid: HashMap<&str, &Node> = matched
        .iter()
        .map(|n| (n.provenance.identity.source_id.as_str(), *n))
        .collect();
    for b in &mut bundles {
        let sid = b.finding.provenance.identity.source_id.as_str();
        if let Some(n) = matched_by_sid.get(sid) {
            b.finding = (*n).clone();
        }
    }

    let attempt_seq = |n: &Node| match &n.data {
        NodeData::Remediation(d) => d.sequence,
        _ => None,
    };
    bundles.sort_by(|a, b| {
        let fa = &a.finding.provenance;
        let fb = &b.finding.provenance;
        let key = |f: &crate::model::Provenance, n: &Node| {
            (
                f.source_seq,
                f.identity.source_id.as_str().to_string(),
                attempt_seq(n).is_none(),
                attempt_seq(n),
                n.provenance.identity.source_id.as_str().to_string(),
            )
        };
        key(fa, &a.attempt).cmp(&key(fb, &b.attempt))
    });
    let limit = query.limit.clamp(1, MAX_BUNDLES);
    let dropped = bundles.len().saturating_sub(limit) as u64;
    if dropped > 0 {
        truncated = true;
        bundles.truncate(limit);
    }
    evidence_notes(&matched, &bundles, &coverage, &mut missing, &mut warnings);

    // A grounded match without any bound attempt is still a match —
    // name it honestly instead of letting it vanish into the bundle
    // set. Only when the binding-edge scan completed, though: a
    // truncated pass cannot tell "no attempt" from "not yet resolved".
    if binding_edges_complete {
        for n in &matched {
            let sid = n.provenance.identity.source_id.as_str();
            if !findings_with_attempts.contains(sid) {
                missing.push(format!("finding {sid} has no recorded repair attempts"));
            }
        }
    }
    let status = if bundles.is_empty() {
        if total_attempts > 0 && !truncated {
            // Attempts exist in the ledger but none has a current
            // revision — retracted, not absent.
            missing.push(format!(
                "{total_attempts} recorded attempt(s) have no current revision"
            ));
        }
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

    let bundles = bundles
        .iter()
        .map(|b| {
            let mut v = serialize_bundle(b)?;
            v["match"] = serde_json::json!(match_kind);
            v["finding"] = serde_json::json!(&b.finding);
            let sid = b.finding.provenance.identity.source_id.as_str();
            if let Some(edge) = grounding_edges.get(sid) {
                v["match_edge"] = serde_json::json!(edge);
            }
            if inference.get(sid).copied().unwrap_or(false) {
                v["inference"] = serde_json::json!("human_inference");
            }
            Ok(v)
        })
        .collect::<Result<Vec<_>, RuiError>>()?;

    Ok(HistoryReport {
        status,
        bundles,
        last_sync,
        coverage,
        missing_conditions: missing,
        warnings,
        truncated,
        dropped_bundles: dropped,
        rows_inspected: inspected,
    })
}

/// Resolve a citation locator against verified artifact bytes — the
/// same rules the corpus invariant test pins: a JsonPointer must exist
/// in the payload, a ByteRange must fit inside it.
fn resolve_locator(locator: &Locator, bytes: &[u8]) -> Result<(), String> {
    match locator {
        Locator::JsonPointer(pointer) => {
            let payload: serde_json::Value = serde_json::from_slice(bytes)
                .map_err(|_| "payload is not valid JSON".to_string())?;
            if payload.pointer(pointer).is_some() {
                Ok(())
            } else {
                Err(format!("json pointer `{pointer}` does not resolve"))
            }
        }
        Locator::ByteRange { start, end } => {
            if start <= end && *end as usize <= bytes.len() {
                Ok(())
            } else {
                Err(format!("byte range {start}..{end} exceeds the payload"))
            }
        }
    }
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

/// Serialize one attempt bundle: the attempt revision the `ADDRESSES`
/// edge bound, the edge itself, and its verification evidence — bound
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

/// One `explain` request.
pub struct ExplainQuery<'a> {
    /// The record's `source_id`.
    pub record: &'a str,
}

/// Answer `explain` against the committed index. Read-only;
/// `objects_root` is the artifact object store (`objects/sha256`) the
/// record's cited digests resolve against.
pub fn explain(
    store: &GraphStore,
    objects_root: &Path,
    query: &ExplainQuery<'_>,
) -> Result<HistoryReport, RuiError> {
    explain_bounded(store, objects_root, query, MAX_ROWS_SCANNED)
}

/// `explain` with an explicit scan cap — see [`history_bounded`].
#[doc(hidden)]
pub fn explain_bounded(
    store: &GraphStore,
    objects_root: &Path,
    query: &ExplainQuery<'_>,
    max_rows: u64,
) -> Result<HistoryReport, RuiError> {
    let mut inspected: u64 = 0;
    let mut missing: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut truncated = false;

    let state = store.source_state()?;
    let last_sync = state.as_ref().map(|s| s.checkpoint.clone());
    // Coverage shares the bounded scan: an over-cap coverage set is cut
    // by the query's `LIMIT max+1` sentinel, never read whole and charged
    // row by row.
    let (coverage, coverage_inspected, coverage_truncated) = store.coverage_bounded(max_rows)?;
    inspected = inspected.saturating_add(coverage_inspected);

    // ---- resolve the record in the ledger -------------------------------
    // The requested record is a targeted lookup. Unrelated ledger rows
    // must not consume explain's bounded scan budget.
    if coverage_truncated || inspected >= max_rows {
        missing.push("scan limit reached while scanning coverage".to_string());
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
    let latest = store.latest_record(query.record)?;
    // A targeted lookup bills one row whether it hits or misses — the
    // issued query is the spent work, not only the row it returned.
    inspected = inspected.saturating_add(1);

    let Some(latest) = latest else {
        // Same absent convention as history: record-scope gaps mean the
        // record may never have reached us — abstain rather than claim
        // absence (plan §8). Artifact gaps are warnings.
        let status = if last_sync.is_none() {
            missing.push("no sync has committed to this home".to_string());
            AnswerStatus::Unanswerable
        } else {
            // A gap scoped to the queried record itself, or the retained
            // history boundary, undermines any absence claim — abstain.
            // A gap on another record does not; it surfaces as a warning.
            let mut record_gaps = false;
            for cov in &coverage {
                match &cov.scope {
                    CoverageScope::Artifact { artifact_id, .. } => warnings.push(format!(
                        "artifact {artifact_id} not retrievable: {}",
                        cov.reason
                    )),
                    CoverageScope::Revision { source_id, .. }
                        if source_id.as_str() != query.record =>
                    {
                        warnings.push(describe_coverage(cov));
                    }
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
    };

    // ---- the record's typed view ----------------------------------------
    // Only `node` records have a standalone vertex. Folded entities and
    // link/binding records are real ledger records whose detail lives in
    // the parents they folded into or the edges they produced — the role
    // is itself a complete answer, reported as a warning (their cited
    // refs live only inside the record body the ledger does not store,
    // so they cannot be resolved independently).
    let node = if latest.role == "node" {
        if inspected >= max_rows {
            truncated = true;
            missing.push("scan limit reached while resolving the record vertex".to_string());
            None
        } else {
            let n = store.latest_node(query.record)?;
            inspected = inspected.saturating_add(1);
            if n.is_none() {
                missing.push(format!(
                    "record `{}` is stored as a node but has no vertex — store inconsistency",
                    query.record
                ));
            }
            n
        }
    } else {
        warnings.push(format!(
            "record `{}` is stored as a `{}` record with no standalone vertex; its citations are not independently resolvable",
            query.record, latest.role
        ));
        None
    };

    // ---- cited artifacts resolve against the object store ---------------
    let mut artifacts: Vec<serde_json::Value> = Vec::new();
    if let Some(n) = &node {
        for r in &n.provenance.source_refs {
            if inspected >= max_rows {
                truncated = true;
                missing.push("scan limit reached while resolving cited artifacts".to_string());
                break;
            }
            inspected = inspected.saturating_add(1);
            let path = objects_root.join(r.sha256.as_str());
            let mut detail = String::new();
            let resolution = match std::fs::read(&path) {
                Ok(bytes) if sha256(&bytes) == r.sha256.as_str() => {
                    // Digest match proves the bytes — the locator must
                    // still resolve inside them, or the citation points
                    // at a fragment the artifact does not carry.
                    match resolve_locator(&r.locator, &bytes) {
                        Ok(()) => "resolvable",
                        Err(why) => {
                            detail = format!(" ({why})");
                            "unresolvable"
                        }
                    }
                }
                Ok(_) => "tampered",
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => "absent",
                // One unreadable artifact is answer content, not a store
                // failure — the same granularity as absent/tampered. Keep
                // the io error kind so the cause stays diagnosable.
                Err(e) => {
                    detail = format!(" ({:?})", e.kind());
                    "unresolvable"
                }
            };
            if resolution != "resolvable" {
                missing.push(format!(
                    "artifact {} cited by record `{}` is {resolution}{detail}",
                    r.artifact_id, query.record
                ));
            }
            artifacts.push(serde_json::json!({
                "artifact_id": r.artifact_id,
                "sha256": r.sha256,
                "locator": r.locator,
                "resolution": resolution,
            }));
        }
    }

    // ---- incident edges --------------------------------------------------
    // Candidate edge rows, targeted current-revision lookups, and exact
    // endpoint resolution share one budget. The store returns only fully
    // resolved edges, so a high-fan-out cut cannot silently become an
    // empty-but-complete edge list.
    let remaining = max_rows.saturating_sub(inspected);
    let edge_scan = store.resolved_incident_edges_bounded(query.record, remaining)?;
    inspected = inspected.saturating_add(edge_scan.rows_inspected);
    let edges = edge_scan.edges;
    let link_revisions = edge_scan.link_revisions;
    if edge_scan.truncated {
        truncated = true;
        missing.push("scan limit reached while resolving incident edges".to_string());
    }
    // An edge row whose link record is absent from the ledger is a store
    // inconsistency, not a stale edge — it drops from the answer as an
    // explicit condition, never silently.
    for (sid, revision) in &link_revisions {
        if revision.is_none() {
            missing.push(format!(
                "link record `{sid}` produced edges but has no ledger row — store inconsistency"
            ));
        }
    }
    let mut edge_reports: Vec<serde_json::Value> = Vec::new();
    for resolved in edges {
        if resolved.from.is_none() || resolved.to.is_none() {
            missing.push(format!(
                "edge {} has an endpoint missing from the store",
                resolved.edge.id.as_str()
            ));
        }
        let from = endpoint(&resolved.edge.from, resolved.from.as_ref());
        let to = endpoint(&resolved.edge.to, resolved.to.as_ref());
        edge_reports.push(serde_json::json!({
            "edge": resolved.edge,
            "from": from,
            "to": to,
        }));
    }

    // Declared gaps on the queried record: a revision-scoped gap can
    // name a revision that never reached us — possibly newer than the
    // stored `latest` — so "current" is only claimed against what was
    // actually committed. History-boundary and other records' gaps do
    // not threaten the present record's current view; they warn.
    for cov in &coverage {
        match &cov.scope {
            CoverageScope::Revision {
                source_id,
                revision,
            } if source_id.as_str() == query.record
                || link_revisions.contains_key(source_id.as_str()) =>
            {
                // Only a gap that can hide evidence this answer uses is
                // a missing condition: for the queried record, the
                // presented `latest` revision or a revision that never
                // committed (possibly newer); for a link record the edge
                // scan consulted, the committed revision the presented
                // edges were read against or a never-committed one — a
                // withheld newer link revision would leave stale edges
                // presented as current. A gap naming a committed older
                // revision does not threaten the view — warn.
                let presented = if source_id.as_str() == query.record {
                    Some(latest.revision.as_str())
                } else {
                    link_revisions[source_id.as_str()].as_deref()
                };
                let committed_older = if presented.is_some_and(|p| revision.as_str() != p) {
                    if inspected >= max_rows {
                        truncated = true;
                        missing.push(
                            "scan limit reached while classifying record coverage".to_string(),
                        );
                        false
                    } else {
                        inspected = inspected.saturating_add(1);
                        store.record_revision_exists(source_id.as_str(), revision.as_str())?
                    }
                } else {
                    false
                };
                if committed_older {
                    warnings.push(describe_coverage(cov));
                } else {
                    missing.push(describe_coverage(cov));
                }
            }
            CoverageScope::Artifact { artifact_id, .. } => warnings.push(format!(
                "artifact {artifact_id} not retrievable: {}",
                cov.reason
            )),
            // History boundary and other records' gaps do not threaten
            // this record's own view — surfaced as warnings, mirroring
            // the absent path.
            CoverageScope::History { .. } | CoverageScope::Revision { .. } => {
                warnings.push(describe_coverage(cov));
            }
        }
    }

    let status = if truncated || !missing.is_empty() {
        AnswerStatus::Incomplete
    } else {
        AnswerStatus::Answered
    };

    let bundle = serde_json::json!({
        "record": {
            "source_id": query.record,
            "revision": latest.revision,
            "revision_seq": latest.revision_seq,
            "body_sha256": latest.body_sha256,
            "role": latest.role,
            "node": node,
        },
        "artifacts": artifacts,
        "edges": edge_reports,
    });

    missing.sort();
    missing.dedup();
    warnings.sort();
    warnings.dedup();

    Ok(HistoryReport {
        status,
        bundles: vec![bundle],
        last_sync,
        coverage,
        missing_conditions: missing,
        warnings,
        truncated,
        dropped_bundles: 0,
        rows_inspected: inspected,
    })
}

/// One resolved edge endpoint: the vertex id plus the source revision it
/// was written against, or null when the vertex is gone (an integrity
/// problem reported alongside, never silently rewritten).
fn endpoint(id: &crate::model::NodeId, node: Option<&Node>) -> serde_json::Value {
    match node {
        Some(n) => serde_json::json!({
            "id": id,
            "source_id": n.provenance.identity.source_id,
            "revision": n.provenance.identity.revision,
            "missing": false,
        }),
        None => serde_json::json!({
            "id": id,
            "source_id": null,
            "revision": null,
            "missing": true,
        }),
    }
}

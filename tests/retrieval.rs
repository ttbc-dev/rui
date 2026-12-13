//! R3 `history` — repair attempts for a finding with bound and
//! declared-unbound verifications, answered from the committed index.
//! Drives the real path: fixture `EvidenceSource` → sync → read-only
//! `GraphStore` → `query::history`, plus the `rui history` CLI.

use rui::graph::{CommitInput, GraphStore, RecordLink, RecordRevision, SourceState};
use rui::home::Home;
use rui::limits::Limits;
use rui::model::{
    CoverageCode, CoverageScope, EvidenceBatch, InstallationId, NodeData, StoreEpoch,
};
use rui::protocol::ExportPage;
use rui::query::{self, HistoryQuery};
use rui::source::{EvidenceSource, FixtureSource};
use rui::sync::{self, WireBatch, normalize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/taisan-evidence-v1")
}

fn doc(rel: &str) -> Vec<u8> {
    fs::read(fixture_dir().join(rel)).unwrap()
}

/// The self-contained retrieval snapshot: two ordered attempts on
/// `rule-ledger-flaky` (failed then passed, each bound to a verification)
/// and one attempt on `rule-ledger-order` whose declared verification
/// binding commits unbound coverage.
fn retrieval_source() -> FixtureSource {
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("retrieval/export.json"));
    source
}

fn populated_source() -> FixtureSource {
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("populated/export-page-01.json"));
    source.push_export_doc(doc("populated/export-page-02.json"));
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    source
}

/// The explain snapshot: two edge-less findings — `f-plain` citing the
/// served observations artifact, `f-orphan` citing a never-delivered
/// digest.
fn explain_source() -> FixtureSource {
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("retrieval/explain.json"));
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    source
}

/// A deterministic synthetic export with `edge_count` distinct asserted
/// links from `f-plain` to `inv-1`. It starts from the committed explain
/// fixture and pages the generated records at the contractual hard maximum.
/// The high-fan-out regression uses more links than `MAX_ROWS_SCANNED`.
fn explain_high_fanout_source(edge_count: usize) -> FixtureSource {
    let mut source = FixtureSource::new();
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );

    let mut base: Value = serde_json::from_slice(&doc("retrieval/explain.json")).unwrap();
    let populated: Value = serde_json::from_slice(&doc("populated/export-page-01.json")).unwrap();
    let invariant = populated["envelope"]["result"]["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["source_id"] == "inv-1")
        .unwrap()
        .clone();
    let artifact_sha = base["envelope"]["result"]["artifacts"][0]["sha256"]
        .as_str()
        .unwrap()
        .to_string();
    base["envelope"]["result"]["entities"]
        .as_array_mut()
        .unwrap()
        .push(invariant);

    let mut links = Vec::with_capacity(edge_count);
    for i in 0..edge_count {
        let source_id = format!("fanout-link-{i:04}");
        let body = serde_json::json!({
            "record_kind": "link",
            "source_id": source_id,
            "revision": "r1",
            "revision_seq": 1,
            "work_id": "work-ledger-check",
            "assertion": {"kind": "observed"},
            "source_refs": [{
                "artifact_id": "observations",
                "sha256": artifact_sha,
                "locator": {"kind": "json_pointer", "pointer": format!("/{source_id}/r1")}
            }],
            "operation": "link",
            "relation": "finding_violates_invariant",
            "from": {"source_id": "f-plain", "revision": "r1"},
            "to": {"source_id": "inv-1", "revision": "r1"}
        });
        let body_json = format!("{}\n", serde_json::to_string(&body).unwrap());
        links.push(serde_json::json!({
            "source_id": source_id,
            "revision": "r1",
            "revision_seq": 1,
            "change_seq": 100 + i as u64,
            "body_json": body_json,
            "body_sha256": rui::protocol::sha256(body_json.as_bytes())
        }));
    }

    let result = &base["envelope"]["result"];
    let entities = result["entities"].as_array().unwrap().clone();
    let artifacts = result["artifacts"].as_array().unwrap().clone();
    let gaps = result["gaps"].as_array().unwrap().clone();
    let mut pages = Vec::new();
    let mut entities = entities.into_iter();
    let mut links = links.into_iter();
    let mut first = true;
    loop {
        let mut page_entities = Vec::new();
        let mut page_links = Vec::new();
        if first {
            page_entities.extend(entities.by_ref());
        }
        let remaining = 500usize.saturating_sub(page_entities.len());
        page_links.extend(links.by_ref().take(remaining));
        if page_entities.is_empty() && page_links.is_empty() {
            break;
        }
        let record_key = |record: &Value| {
            (
                record["change_seq"].as_u64().unwrap(),
                record["source_id"].as_str().unwrap().to_owned(),
                record["revision"].as_str().unwrap().to_owned(),
            )
        };
        page_entities.sort_by_key(|record| record_key(record));
        page_links.sort_by_key(|record| record_key(record));
        pages.push((page_entities, page_links, first));
        first = false;
    }

    let page_count = pages.len();
    for (index, (entities, links, first)) in pages.into_iter().enumerate() {
        let mut page = base.clone();
        let last = index + 1 == page_count;
        page["request"] = serde_json::json!({
            "protocol_version": "rui-evidence/1",
            "after": null,
            "cursor": if index == 0 { None } else { Some(format!("fanout-page-{index}")) },
            "limit": 500
        });
        page["envelope"]["as_of"] = serde_json::json!(10_000);
        let result = &mut page["envelope"]["result"];
        result["snapshot_id"] = serde_json::json!("snapshot-explain-fanout");
        result["snapshot_seq"] = serde_json::json!(10_000);
        result["retained_from_seq"] = serde_json::json!(1);
        result["after_seq"] = serde_json::Value::Null;
        result["entities"] = serde_json::json!(entities);
        result["links"] = serde_json::json!(links);
        result["artifacts"] = if first {
            serde_json::json!(artifacts.clone())
        } else {
            serde_json::json!([])
        };
        result["gaps"] = if first {
            serde_json::json!(gaps.clone())
        } else {
            serde_json::json!([])
        };
        result["next_cursor"] = if last {
            serde_json::Value::Null
        } else {
            serde_json::json!(format!("fanout-page-{}", index + 1))
        };
        result["checkpoint"] = if last {
            serde_json::json!("checkpoint-explain-fanout")
        } else {
            serde_json::Value::Null
        };
        source.push_export_doc(serde_json::to_vec(&page).unwrap());
    }
    source
}

fn init_home() -> (tempfile::TempDir, Home) {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::resolve(Some(dir.path().join("rui-home")), None, None, None).unwrap();
    home.init().unwrap();
    (dir, home)
}

fn synced_home(source: &mut dyn EvidenceSource) -> (tempfile::TempDir, Home) {
    let (dir, home) = init_home();
    sync::sync(&home, source, &Limits::default()).unwrap();
    (dir, home)
}

/// Open the index the way `rui history` does: read-only, never writing.
fn reader(home: &Home) -> GraphStore {
    GraphStore::open_read_only(&home.path().join("graph")).unwrap()
}

fn report(home: &Home, finding: &str) -> query::HistoryReport {
    query::history(
        &reader(home),
        &HistoryQuery {
            finding,
            limit: query::DEFAULT_BUNDLES,
        },
    )
    .unwrap()
}

fn attempt_id(bundle: &Value) -> &str {
    bundle["attempt"]["provenance"]["identity"]["source_id"]
        .as_str()
        .unwrap()
}

fn verification_id(entry: &Value) -> &str {
    entry["verification"]["provenance"]["identity"]["source_id"]
        .as_str()
        .unwrap()
}

#[test]
fn two_ordered_attempts_with_bound_verifications_answer() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let report = report(&home, "rule-ledger-flaky");

    assert_eq!(report.last_sync.as_deref(), Some("checkpoint-retrieval"));
    assert_eq!(report.bundles.len(), 2, "{:?}", report.missing_conditions);
    // Ordered attempts: failed first (seq 1), passed later (seq 2).
    assert_eq!(attempt_id(&report.bundles[0]), "repair-x1");
    assert_eq!(attempt_id(&report.bundles[1]), "repair-x2");
    assert_eq!(
        report.bundles[0]["attempt"]["data"]["Remediation"]["status"]
            .as_str()
            .unwrap(),
        "Failed"
    );
    assert_eq!(
        report.bundles[1]["attempt"]["data"]["Remediation"]["status"]
            .as_str()
            .unwrap(),
        "Passed"
    );
    // Each attempt reports its own bound verification — bound ≠ passed:
    // check-x1 failed, check-x2 passed, both confirmed against the
    // attempt's result head.
    for (bundle, check, state) in [
        (&report.bundles[0], "check-x1", "Failed"),
        (&report.bundles[1], "check-x2", "Passed"),
    ] {
        let verifs = bundle["verifications"].as_array().unwrap();
        assert_eq!(verifs.len(), 1);
        assert_eq!(verifs[0]["binding"].as_str().unwrap(), "bound");
        assert_eq!(verification_id(&verifs[0]), check);
        assert_eq!(
            verifs[0]["verification"]["data"]["Verification"]["status"]
                .as_str()
                .unwrap(),
            state
        );
        assert!(verifs[0]["edge"].is_object());
    }
    // No missing facts for this finding → complete answer.
    assert!(
        report.missing_conditions.is_empty(),
        "{:?}",
        report.missing_conditions
    );
    assert_eq!(
        report.status,
        rui::output::AnswerStatus::Answered,
        "{:?}",
        report.missing_conditions
    );
    assert!(report.rows_inspected > 0);
    assert!(!report.truncated);
    // The retention-expired artifact surfaces as a warning, not a gap in
    // the answer's facts.
    assert!(
        report.warnings.iter().any(|w| w.contains("observations")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn unbound_verification_is_reported_never_inferred() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let report = report(&home, "rule-ledger-order");

    assert_eq!(report.bundles.len(), 1);
    let bundle = &report.bundles[0];
    assert_eq!(attempt_id(bundle), "repair-y1");
    let verifs = bundle["verifications"].as_array().unwrap();
    assert_eq!(verifs.len(), 1);
    let entry = &verifs[0];
    // Declared but unbound: the link record is the evidence, the coverage
    // reason is reported, and no VALIDATES edge is invented.
    assert_eq!(entry["binding"].as_str().unwrap(), "unbound");
    assert_eq!(verification_id(entry), "check-y1");
    assert_eq!(
        entry["link"]["source_id"].as_str().unwrap(),
        "binding-check-y1"
    );
    assert_eq!(
        entry["link"]["relation"].as_str().unwrap(),
        "verification_tests_repair"
    );
    assert_eq!(
        entry["link"]["to"]["source_id"].as_str().unwrap(),
        "repair-y1"
    );
    assert!(!entry["reason"].as_str().unwrap().is_empty());
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("check-y1") && m.contains("unbound")),
        "{:?}",
        report.missing_conditions
    );
    // The coverage row that withheld the edge is itself visible.
    assert!(report.coverage.iter().any(|c| {
        matches!(c.code, CoverageCode::UnconfirmedHeadBinding)
            && matches!(
                &c.scope,
                CoverageScope::Revision { source_id, .. }
                    if source_id.as_str() == "binding-check-y1"
            )
    }));
}

#[test]
fn absent_finding_with_coverage_is_abstained_not_unanswerable() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let report = report(&home, "rule-never-seen");

    assert_eq!(report.status, rui::output::AnswerStatus::Abstained);
    assert!(report.bundles.is_empty());
    // Coverage rows exist (unbound binding + expired artifact), so the
    // answer cannot claim the finding does not exist in the source.
    assert!(!report.missing_conditions.is_empty());
}

#[test]
fn never_synced_home_is_unanswerable() {
    let (_dir, home) = init_home();
    let report = query::no_index_report();
    assert_eq!(report.status, rui::output::AnswerStatus::Unanswerable);
    assert!(report.last_sync.is_none());
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("no sync"))
    );
    drop(report);
    // And the graph dir is still empty — nothing was opened or written.
    assert!(
        home.path()
            .join("graph")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn populated_finding_reports_history_gap_as_incomplete() {
    let (_dir, home) = synced_home(&mut populated_source());
    let report = report(&home, "rule-ledger-dup");

    // repair-b is bound and verified, but the retained-history boundary
    // means earlier attempts may never have reached us — never claimed
    // complete.
    assert_eq!(report.bundles.len(), 1, "{:?}", report.missing_conditions);
    assert_eq!(attempt_id(&report.bundles[0]), "repair-b");
    assert_eq!(
        report.bundles[0]["verifications"][0]["binding"]
            .as_str()
            .unwrap(),
        "bound"
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("retained history")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn tombstoned_finding_is_absent_from_current_reads() {
    let (_dir, home) = synced_home(&mut populated_source());
    // finding-b r2 is an entity tombstone: the current revision retracts
    // the record, so the finding is absent from the index the answer
    // reads — abstained (coverage exists), never unanswerable.
    let report = report(&home, "rule-ledger-gap");
    assert_eq!(report.status, rui::output::AnswerStatus::Abstained);
    assert!(report.bundles.is_empty());
}

#[test]
fn retracted_binding_is_a_retraction_not_a_bound_check() {
    // Sync the retrieval snapshot, then the delta that tombstones both
    // verification bindings. `binding-check-x1` was bound — its latest
    // revision retracts the VALIDATES edge even though the tombstone's
    // endpoints live in stored history.
    let mut source = retrieval_source();
    let (_dir, home) = synced_home(&mut source);
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retrieval/retract-bindings.json"));
    sync::sync(&home, &mut delta, &Limits::default()).unwrap();
    let report = report(&home, "rule-ledger-flaky");

    assert_eq!(report.bundles.len(), 2, "{:?}", report.missing_conditions);
    // repair-x1's only verification was the retracted check-x1 binding:
    // nothing bound, nothing unbound, and the attempt is partial.
    let verifs = report.bundles[0]["verifications"].as_array().unwrap();
    assert!(verifs.is_empty(), "{verifs:?}");
    // repair-x2's binding was not retracted and stays bound.
    assert_eq!(
        report.bundles[1]["verifications"][0]["binding"]
            .as_str()
            .unwrap(),
        "bound"
    );
    // The retraction is surfaced as a warning, not silently dropped.
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("binding-check-x1") && w.contains("retracted")),
        "{:?}",
        report.warnings
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
}

#[test]
fn retracted_declaration_is_never_reported_unbound() {
    // `binding-check-y1` was a declared-unbound verification. Its
    // tombstone must not be recycled into an "unbound" entry — that
    // would fabricate a declaration the source withdrew.
    let mut source = retrieval_source();
    let (_dir, home) = synced_home(&mut source);
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retrieval/retract-bindings.json"));
    sync::sync(&home, &mut delta, &Limits::default()).unwrap();
    let report = report(&home, "rule-ledger-order");

    assert_eq!(report.bundles.len(), 1);
    let verifs = report.bundles[0]["verifications"].as_array().unwrap();
    assert!(verifs.is_empty(), "{verifs:?}");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("binding-check-y1") && w.contains("retracted")),
        "{:?}",
        report.warnings
    );
    assert!(
        !report
            .missing_conditions
            .iter()
            .any(|m| m.contains("unbound")),
        "{:?}",
        report.missing_conditions
    );
    // The tombstone's unplaceable coverage is scoped at the retracting
    // revision (binding-check-y1@r2) — a revision this answer does not
    // use — so it must not surface as a missing condition either.
    assert!(
        !report
            .missing_conditions
            .iter()
            .any(|m| m.contains("binding-check-y1")),
        "{:?}",
        report.missing_conditions
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
}

#[test]
fn corrected_verification_is_reported_at_the_bound_revision() {
    // A VALIDATES edge binds the exact endpoint revision the source
    // named. When the check is later corrected — check-x1@r2 flips to
    // passed — history must still report the bound r1 revision, never
    // rebind the edge to the corrected body (plan §8).
    let mut source = retrieval_source();
    let (_dir, home) = synced_home(&mut source);

    // Delta: check-x1 gains a corrected r2 revision; the binding link
    // is untouched, so the VALIDATES edge still names r1.
    let mut delta: Value = serde_json::from_slice(&doc("retrieval/retract-bindings.json")).unwrap();
    let result = &mut delta["envelope"]["result"];
    result["links"] = serde_json::json!([]);
    result["gaps"] = serde_json::json!([]);

    let export: Value = serde_json::from_slice(&doc("retrieval/export.json")).unwrap();
    let check = export["envelope"]["result"]["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["source_id"] == "check-x1")
        .unwrap()
        .clone();
    let mut body: Value = serde_json::from_str(check["body_json"].as_str().unwrap()).unwrap();
    body["revision"] = serde_json::json!("r2");
    body["revision_seq"] = serde_json::json!(2);
    body["payload"]["state"] = serde_json::json!("passed");
    body["payload"]["exit_code"] = serde_json::json!(0);
    body["source_refs"][0]["locator"]["pointer"] = serde_json::json!("/check-x1/r2");
    let body_json = format!("{}\n", serde_json::to_string(&body).unwrap());
    let mut record = check;
    record["revision"] = serde_json::json!("r2");
    record["revision_seq"] = serde_json::json!(2);
    record["change_seq"] = serde_json::json!(70);
    record["body_json"] = serde_json::json!(body_json.clone());
    record["body_sha256"] = serde_json::json!(rui::protocol::sha256(body_json.as_bytes()));
    result["entities"] = serde_json::json!([record]);

    let mut delta_source = FixtureSource::new();
    delta_source.push_export_doc(serde_json::to_vec(&delta).unwrap());
    sync::sync(&home, &mut delta_source, &Limits::default()).unwrap();

    let report = report(&home, "rule-ledger-flaky");
    let repair_x1 = report
        .bundles
        .iter()
        .find(|b| attempt_id(b) == "repair-x1")
        .expect("repair-x1 bundle");
    let verif = &repair_x1["verifications"][0];
    assert_eq!(verif["binding"].as_str().unwrap(), "bound");
    assert_eq!(
        verif["verification"]["provenance"]["identity"]["revision"]
            .as_str()
            .unwrap(),
        "r1",
        "the bound revision is reported, not the corrected r2: {verif}"
    );
    // The corrected revision is current — proving the bundle did not
    // simply fail to see it.
    let store = reader(&home);
    let current = store.current_node("check-x1").unwrap().unwrap();
    assert_eq!(
        current.provenance.identity.revision.as_str(),
        "r2",
        "sanity: r2 is the current revision"
    );
}

#[test]
fn scan_limit_downgrades_rather_than_claiming_completeness() {
    // The bounded-scan contract: cutting the row budget mid-evaluation
    // leaves an honest partial answer — truncated, Incomplete, and a
    // missing condition naming what was not evaluated. It must never
    // fabricate "no repair attempts are recorded".
    let (_dir, home) = synced_home(&mut retrieval_source());
    let store = reader(&home);
    let full = report(&home, "rule-ledger-flaky");
    assert!(full.rows_inspected > 0);

    // Cut before the attempt loop finishes: nothing evaluated, but the
    // attempts are recorded — the answer must not claim their absence.
    let cut = query::history_bounded(
        &store,
        &HistoryQuery {
            finding: "rule-ledger-flaky",
            limit: query::DEFAULT_BUNDLES,
        },
        full.rows_inspected - 15,
    )
    .unwrap();
    assert!(cut.truncated);
    assert_eq!(cut.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        cut.missing_conditions
            .iter()
            .any(|m| m.contains("scan limit reached before")),
        "{:?}",
        cut.missing_conditions
    );
    assert!(
        !cut.missing_conditions
            .iter()
            .any(|m| m.contains("no repair attempts")),
        "{:?}",
        cut.missing_conditions
    );
}

/// A fresh home holding one finding node and nothing else — a fully
/// scanned finding with a known-zero attempt set.
fn home_with_isolated_finding(key: &str) -> (tempfile::TempDir, Home) {
    let doc_value: Value = serde_json::from_slice(&doc("retrieval/export.json")).unwrap();
    let page: ExportPage = serde_json::from_value(doc_value["envelope"]["result"].clone()).unwrap();
    let full = normalize(&WireBatch::new(&[page])).unwrap();
    let node = full
        .nodes
        .iter()
        .find(|n| matches!(&n.data, NodeData::Finding(f) if f.source_finding_key == key))
        .unwrap()
        .clone();
    let id = node.provenance.identity.clone();
    let record = RecordRevision {
        source_id: id.source_id.as_str().to_string(),
        revision: id.revision.as_str().to_string(),
        revision_seq: id.revision_seq,
        body_sha256: node.provenance.body_sha256.as_str().to_string(),
        link: None,
    };
    let batch = EvidenceBatch {
        installation: id.installation.clone(),
        epoch: id.epoch.clone(),
        snapshot_seq: 1,
        nodes: vec![node],
        edges: Vec::new(),
        coverage: Vec::new(),
    };
    let state = SourceState {
        installation_id: id.installation.as_str().to_string(),
        store_epoch: id.epoch.as_str().to_string(),
        protocol_version: "evidence-export/1".to_string(),
        mapping_version: "1".to_string(),
        checkpoint: "checkpoint-isolated".to_string(),
        snapshot_seq: 1,
        last_sync: 1,
        receipt_id: None,
        record_count: 1,
        artifact_count: 0,
    };
    let (dir, home) = init_home();
    GraphStore::open(&home.path().join("graph"))
        .unwrap()
        .commit(&CommitInput {
            batch: &batch,
            records: &[record],
            source_state: &state,
        })
        .unwrap();
    (dir, home)
}

#[test]
fn large_store_unrelated_link_revisions_do_not_starve_history() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let small = report(&home, "rule-ledger-flaky");
    assert_eq!(small.bundles.len(), 2);
    assert!(!small.truncated);

    // >1000 link revisions that history does not traverse. Before the
    // witnessed-row accounting these charged the whole ledger twice and
    // exhausted the 2000-row cap before any attempt was evaluated.
    let mut store = GraphStore::open(&home.path().join("graph")).unwrap();
    let state = store.source_state().unwrap().unwrap();
    let records: Vec<RecordRevision> = (0..1001)
        .map(|i| RecordRevision {
            source_id: format!("unrelated-link-{i:04}"),
            revision: "r1".to_string(),
            revision_seq: 1000 + i as u64,
            body_sha256: format!("{i:064x}"),
            link: Some(RecordLink {
                relation: "round_has_repair".to_string(),
                from_source_id: "unrelated-round".to_string(),
                from_revision: "r1".to_string(),
                to_source_id: format!("unrelated-repair-{i:04}"),
                to_revision: "r1".to_string(),
                tombstone: false,
            }),
        })
        .collect();
    let batch = EvidenceBatch {
        installation: InstallationId(state.installation_id.clone()),
        epoch: StoreEpoch(state.store_epoch.clone()),
        snapshot_seq: state.snapshot_seq,
        nodes: Vec::new(),
        edges: Vec::new(),
        coverage: Vec::new(),
    };
    let mut ss = state.clone();
    ss.record_count = records.len() as u64;
    store
        .commit(&CommitInput {
            batch: &batch,
            records: &records,
            source_state: &ss,
        })
        .unwrap();
    drop(store);

    let large = report(&home, "rule-ledger-flaky");
    assert_eq!(large.bundles, small.bundles);
    assert_eq!(large.status, small.status);
    assert!(!large.truncated);
    assert!(
        large.rows_inspected < query::MAX_ROWS_SCANNED,
        "rows_inspected {} hit the cap",
        large.rows_inspected
    );
}

#[test]
fn truncated_finding_scan_is_incomplete_never_absent() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let store = reader(&home);
    let full = report(&home, "rule-ledger-order");
    // Leave room for the coverage rows plus exactly one finding revision:
    // the scan cuts after finding-x, before finding-y (the match).
    let cap = full.coverage.len() as u64 + 1;
    let cut = query::history_bounded(
        &store,
        &HistoryQuery {
            finding: "rule-ledger-order",
            limit: query::DEFAULT_BUNDLES,
        },
        cap,
    )
    .unwrap();

    assert!(cut.truncated);
    assert_eq!(cut.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        cut.missing_conditions
            .iter()
            .any(|m| m.contains("scan limit reached")),
        "{:?}",
        cut.missing_conditions
    );
    assert!(
        !cut.missing_conditions
            .iter()
            .any(|m| m.contains("no sync") || m.contains("finding absent")),
        "{:?}",
        cut.missing_conditions
    );
}

#[test]
fn early_return_under_cap_reports_truncation() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let store = reader(&home);
    // The cap is consumed by coverage before the finding scan: with no
    // match the early return must still report the cut, not completeness.
    let cut = query::history_bounded(
        &store,
        &HistoryQuery {
            finding: "no-such-finding",
            limit: query::DEFAULT_BUNDLES,
        },
        1,
    )
    .unwrap();

    assert!(cut.truncated);
    assert_eq!(cut.status, rui::output::AnswerStatus::Incomplete);
    assert_eq!(cut.dropped_bundles, 0);
    assert!(cut.bundles.is_empty());
}

#[test]
fn fully_scanned_finding_without_attempts_is_a_known_zero() {
    let (_dir, home) = home_with_isolated_finding("rule-ledger-flaky");
    let report = report(&home, "rule-ledger-flaky");

    assert!(!report.truncated);
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(report.bundles.is_empty());
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("no repair attempts are recorded")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn delta_bound_attempt_without_verification_is_incomplete() {
    // Syncing populated + its delta binds repair-c to finding-a through
    // the delta link (the endpoint resolves in retained history). The
    // attempt carries no verification evidence → incomplete.
    let mut source = populated_source();
    let (_dir, home) = synced_home(&mut source);
    // The populated sync stops at its checkpoint; a second sync resumes
    // and consumes the delta export.
    let mut delta = FixtureSource::new();
    delta.push_export_doc(doc("retry/delta-after-checkpoint.json"));
    sync::sync(&home, &mut delta, &Limits::default()).unwrap();
    let report = report(&home, "rule-ledger-dup");

    assert_eq!(report.bundles.len(), 2, "{:?}", report.missing_conditions);
    assert_eq!(attempt_id(&report.bundles[0]), "repair-b");
    assert_eq!(attempt_id(&report.bundles[1]), "repair-c");
    assert!(
        report.bundles[1]["verifications"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("no recorded verification")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn limit_truncates_bundles_and_downgrades() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let report = query::history(
        &reader(&home),
        &HistoryQuery {
            finding: "rule-ledger-flaky",
            limit: 1,
        },
    )
    .unwrap();

    assert_eq!(report.bundles.len(), 1);
    assert_eq!(attempt_id(&report.bundles[0]), "repair-x1");
    assert!(report.truncated);
    assert_eq!(report.dropped_bundles, 1);
    // Truncation claims no completeness.
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
}

#[test]
fn limit_zero_clamps_instead_of_fabricating_absence() {
    // Library callers are not the CLI: `limit: 0` must not produce an
    // empty-bundle "no attempts recorded" answer.
    let (_dir, home) = synced_home(&mut retrieval_source());
    let report = query::history(
        &reader(&home),
        &HistoryQuery {
            finding: "rule-ledger-flaky",
            limit: 0,
        },
    )
    .unwrap();
    assert_eq!(report.bundles.len(), 1);
    assert!(report.truncated);
    assert_eq!(report.dropped_bundles, 1);
}

#[test]
fn read_only_open_coexists_with_a_relate_writer() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    // relate's ReadOnly mode loads the committed snapshot+WAL beside a
    // writable owner in the same process — the property `history` relies
    // on below the home-lock layer.
    let _writer = GraphStore::open(&home.path().join("graph")).unwrap();
    let report = report(&home, "rule-ledger-flaky");
    assert_eq!(report.bundles.len(), 2);
    assert_eq!(report.status, rui::output::AnswerStatus::Answered);
}

#[test]
fn cli_history_during_exclusive_lock_is_busy() {
    let (_dir, home) = registered_and_synced();
    // The lock table gives read commands the shared mode: while a sync
    // holds the exclusive lock, `history` is `busy` (exit 4), not a
    // stale read.
    let mut lock = rui::lock::HomeLock::open(&home.lock_path()).unwrap();
    let _guard = lock.acquire(rui::lock::LockMode::Exclusive).unwrap();
    let out = rui_home(
        home.path(),
        &[
            "history",
            "--source",
            "taisan-fixture",
            "--finding",
            "rule-ledger-flaky",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
}

#[test]
fn history_writes_nothing() {
    let (_dir, home) = synced_home(&mut retrieval_source());
    let snapshot = |home: &Home| -> Vec<String> {
        let mut all = Vec::new();
        for sub in ["graph", "staging", "receipts", "objects"] {
            let mut names: Vec<String> = fs::read_dir(home.path().join(sub))
                .unwrap()
                .map(|e| format!("{sub}/{}", e.unwrap().file_name().to_string_lossy()))
                .collect();
            names.sort();
            all.extend(names);
        }
        all
    };
    let before = snapshot(&home);
    let _ = report(&home, "rule-ledger-flaky");
    assert_eq!(before, snapshot(&home));
}

// ---- `rui history` CLI ------------------------------------------------

fn rui_home(home: &Path, args: &[&str]) -> std::process::Output {
    let home_flag = home.to_str().expect("home path is UTF-8");
    let mut full_args = vec!["--home", home_flag];
    full_args.extend_from_slice(args);
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_rui"));
    cmd.args(&full_args).env_clear();
    cmd.output().expect("failed to run rui binary")
}

fn envelope(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout is one JSON document")
}

/// Register the fixture source in the home's config so `history` can
/// scope to it, then sync through the library (the sync CLI is #22).
fn registered_and_synced() -> (tempfile::TempDir, Home) {
    let (dir, home) = init_home();
    let source_cfg = dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let out = rui_home(
        home.path(),
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            "/bin/true",
            "--config",
            source_cfg.to_str().unwrap(),
            "--db",
            source_cfg.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    sync::sync(&home, &mut retrieval_source(), &Limits::default()).unwrap();
    (dir, home)
}

#[test]
fn cli_history_reports_bundles() {
    let (_dir, home) = registered_and_synced();
    let out = rui_home(
        home.path(),
        &[
            "history",
            "--source",
            "taisan-fixture",
            "--finding",
            "rule-ledger-flaky",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env = envelope(&out);
    assert_eq!(env["schema_version"], "rui-output/1");
    assert_eq!(env["query"]["command"], "history");
    assert_eq!(env["query"]["finding"], "rule-ledger-flaky");
    assert_eq!(env["source"], "taisan-fixture");
    assert_eq!(env["last_sync"], "checkpoint-retrieval");
    assert_eq!(env["answer"]["status"], "answered");
    assert_eq!(env["bundles"].as_array().unwrap().len(), 2);
    assert_eq!(env["truncated"], false);
    assert!(env["rows_inspected"].as_u64().unwrap() > 0);
    assert!(env["latency"].as_u64().is_some());
}

#[test]
fn cli_history_never_synced_is_unanswerable() {
    let (_dir, home) = init_home();
    let source_cfg = _dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let out = rui_home(
        home.path(),
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            "/bin/true",
            "--config",
            source_cfg.to_str().unwrap(),
            "--db",
            source_cfg.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let out = rui_home(
        home.path(),
        &[
            "history",
            "--source",
            "taisan-fixture",
            "--finding",
            "rule-ledger-flaky",
        ],
    );
    assert!(out.status.success());
    let env = envelope(&out);
    assert_eq!(env["answer"]["status"], "unanswerable");
    assert!(env["bundles"].as_array().unwrap().is_empty());
    assert_eq!(env["last_sync"], Value::Null);
}

#[test]
fn cli_history_usage_errors() {
    let (_dir, home) = registered_and_synced();
    let run = |args: &[&str]| {
        let out = rui_home(home.path(), args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    };
    run(&["history", "--finding", "rule-ledger-flaky"]); // missing --source
    run(&["history", "--source", "taisan-fixture"]); // missing --finding
    run(&[
        "history",
        "--source",
        "other-source",
        "--finding",
        "rule-ledger-flaky",
    ]); // unregistered source id
    for bad in ["0", "21", "abc", "-1"] {
        run(&[
            "history",
            "--source",
            "taisan-fixture",
            "--finding",
            "rule-ledger-flaky",
            "--limit",
            bad,
        ]);
    }
    run(&["history", "extra", "--source", "x", "--finding", "y"]);
    // History-only flags must not be silently accepted by `source add`.
    run(&[
        "source",
        "add",
        "taisan",
        "--id",
        "a",
        "--bin",
        "/bin/true",
        "--config",
        "/tmp/x",
        "--source",
        "x",
    ]);
    run(&[
        "source",
        "add",
        "taisan",
        "--id",
        "a",
        "--bin",
        "/bin/true",
        "--config",
        "/tmp/x",
        "--finding",
        "y",
    ]);
    run(&[
        "source",
        "add",
        "taisan",
        "--id",
        "a",
        "--bin",
        "/bin/true",
        "--config",
        "/tmp/x",
        "--limit",
        "3",
    ]);
}

// ---- `rui recall` -------------------------------------------------------

/// The recall snapshot (two pages): twenty observed contract findings
/// (+1 inference, +1 interpretation-only), observed/human-inference/
/// model-interpretation violates bindings into inv-1, one observed
/// binding into inv-2, an unviolated anchor inv-3, a violated-but-
/// unrepaired anchor inv-4, a stale-revision violates edge into inv-5,
/// and an uncategorized finding.
fn recall_source() -> FixtureSource {
    let mut source = FixtureSource::new();
    source.push_export_doc(doc("retrieval/recall-page-01.json"));
    source.push_export_doc(doc("retrieval/recall-page-02.json"));
    source
}

fn recall_report(home: &Home, target: query::RecallTarget<'_>) -> query::HistoryReport {
    query::recall(
        &reader(home),
        &query::RecallQuery {
            target,
            limit: query::DEFAULT_BUNDLES,
        },
    )
    .unwrap()
}

fn finding_id(bundle: &Value) -> &str {
    bundle["finding"]["provenance"]["identity"]["source_id"]
        .as_str()
        .unwrap()
}

#[test]
fn recall_invariant_matches_bound_and_inferred_findings() {
    // inv-1 is violated through three link records: observed (f-i1),
    // human_inference (f-hi) and model_interpretation (f-mi). The first
    // two match — the inference rendered explicitly — the third can
    // never ground a match and is counted as an exclusion.
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Invariant("inv-1"));

    assert_eq!(report.bundles.len(), 2, "{:?}", report.missing_conditions);
    assert_eq!(finding_id(&report.bundles[0]), "f-i1");
    assert_eq!(report.bundles[0]["match"], "invariant");
    assert!(report.bundles[0].get("inference").is_none());
    assert_eq!(finding_id(&report.bundles[1]), "f-hi");
    assert_eq!(report.bundles[1]["inference"], "human_inference");
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("model interpretation")),
        "{:?}",
        report.missing_conditions
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
}

#[test]
fn recall_invariant_fully_bound_answer() {
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Invariant("inv-2"));

    assert_eq!(report.bundles.len(), 1, "{:?}", report.missing_conditions);
    assert_eq!(finding_id(&report.bundles[0]), "f-i2");
    assert_eq!(attempt_id(&report.bundles[0]), "repair-i2");
    assert_eq!(
        report.bundles[0]["verifications"][0]["binding"]
            .as_str()
            .unwrap(),
        "bound"
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Answered);
}

#[test]
fn recall_unviolated_anchor_abstains() {
    // inv-3 is declared but no asserted violates edge reaches it —
    // "nothing matched within the known search scope" is an abstention,
    // not an answer and not an error.
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Invariant("inv-3"));

    assert_eq!(report.status, rui::output::AnswerStatus::Abstained);
    assert!(report.bundles.is_empty());
}

#[test]
fn recall_absent_anchor_is_unanswerable() {
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Invariant("inv-absent"));

    assert_eq!(report.status, rui::output::AnswerStatus::Unanswerable);
    assert!(report.bundles.is_empty());
}

#[test]
fn recall_truncated_scan_with_no_match_is_incomplete_not_abstained() {
    // A bounded scan that exceeds its row budget cannot claim "nothing
    // matched" — the empty result is an incomplete observation
    // (plan §8), the same rule history applies to its truncated empty
    // path. inv-3 is declared but violated by nothing.
    let (_dir, home) = synced_home(&mut recall_source());
    let store = reader(&home);
    let report = query::recall_bounded(
        &store,
        &query::RecallQuery {
            target: query::RecallTarget::Invariant("inv-3"),
            limit: query::DEFAULT_BUNDLES,
        },
        1,
    )
    .unwrap();
    assert!(report.truncated);
    assert!(report.bundles.is_empty());
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
}

#[test]
fn recall_category_matches_truncate_with_dropped_count() {
    // contract-mismatch matches twenty observed findings plus the
    // human-inference f-hc; the model-interpretation f-mi2 is excluded.
    // Twenty-one bundles over the default cap of five truncate honestly.
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Category("contract-mismatch"));

    assert_eq!(report.bundles.len(), 5, "{:?}", report.missing_conditions);
    assert!(report.truncated);
    assert_eq!(report.dropped_bundles, 16);
    for b in &report.bundles {
        assert_eq!(b["match"], "category");
    }
    // Deterministic order: finding source sequence — f-c1..f-c5 survive.
    assert_eq!(finding_id(&report.bundles[0]), "f-c1");
    assert_eq!(finding_id(&report.bundles[4]), "f-c5");
    // Uncategorized findings cannot be excluded; f-mi2 cannot ground.
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("declare no category")),
        "{:?}",
        report.missing_conditions
    );
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("model interpretation")),
        "{:?}",
        report.missing_conditions
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
}

#[test]
fn recall_category_cap_drops_finding_primary_tail() {
    // Twenty-one grounded matches exceed the 20-bundle hard cap: the
    // bundles must be collected uncapped, sorted by the §8 finding-first
    // order, and only then dropped — a pre-sort cap in collection order
    // would keep the wrong set and miscount the drop.
    let (_dir, home) = synced_home(&mut recall_source());
    let report = query::recall(
        &reader(&home),
        &query::RecallQuery {
            target: query::RecallTarget::Category("contract-mismatch"),
            limit: 20,
        },
    )
    .unwrap();

    assert_eq!(report.bundles.len(), 20, "{:?}", report.missing_conditions);
    assert_eq!(report.dropped_bundles, 1);
    // §8 order: f-c1..f-c6 (seq 63–68), f-hc (75), f-c7..f-c20 (90–103).
    assert_eq!(finding_id(&report.bundles[0]), "f-c1");
    assert_eq!(finding_id(&report.bundles[6]), "f-hc");
    assert_eq!(finding_id(&report.bundles[19]), "f-c19");
}

#[test]
fn recall_match_without_attempt_is_named() {
    // inv-4 is violated by f-i3, which has no recorded repair attempt:
    // the grounded match must be named, not silently dropped.
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Invariant("inv-4"));

    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(report.bundles.is_empty());
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("f-i3") && m.contains("no recorded repair attempts")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn recall_stale_anchor_revision_is_not_a_match() {
    // inv-5's current revision is r2; its only violates edge binds the
    // stale r1. The edge is not a match — honest abstention.
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Invariant("inv-5"));

    assert_eq!(report.status, rui::output::AnswerStatus::Abstained);
    assert!(report.bundles.is_empty());
}

#[test]
fn recall_category_nothing_matched_abstains() {
    let (_dir, home) = synced_home(&mut recall_source());
    let report = recall_report(&home, query::RecallTarget::Category("nonexistent"));

    assert_eq!(report.status, rui::output::AnswerStatus::Abstained);
    assert!(report.bundles.is_empty());
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("declare no category")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn cli_recall_usage_errors() {
    let (_dir, home) = registered_and_synced();
    let run = |args: &[&str]| {
        let out = rui_home(home.path(), args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    // Exactly one of --invariant / --category, plus --source.
    run(&[
        "recall",
        "--source",
        "taisan-fixture",
        "--invariant",
        "inv-1",
        "--category",
        "x",
    ]);
    run(&["recall", "--source", "taisan-fixture"]); // neither selector
    run(&["recall", "--invariant", "inv-1"]); // missing --source
    run(&[
        "recall",
        "--source",
        "taisan-fixture",
        "--invariant",
        "inv-1",
        "--finding",
        "y",
    ]); // history-only flag rejected
    for bad in ["0", "21", "abc"] {
        run(&[
            "recall",
            "--source",
            "taisan-fixture",
            "--invariant",
            "inv-1",
            "--limit",
            bad,
        ]);
    }
    run(&["recall", "extra", "--source", "x", "--invariant", "y"]);
    // Recall-only flags must not be silently accepted elsewhere.
    run(&[
        "source",
        "add",
        "taisan",
        "--id",
        "a",
        "--bin",
        "/bin/true",
        "--config",
        "/tmp/x",
        "--invariant",
        "inv-1",
    ]);
    run(&[
        "history",
        "--source",
        "x",
        "--finding",
        "y",
        "--category",
        "c",
    ]);
}

/// Register the fixture source and sync the recall snapshot (the sync
/// CLI is #22).
fn registered_and_recall_synced() -> (tempfile::TempDir, Home) {
    let (dir, home) = init_home();
    let source_cfg = dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let out = rui_home(
        home.path(),
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            "/bin/true",
            "--config",
            source_cfg.to_str().unwrap(),
            "--db",
            source_cfg.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    sync::sync(&home, &mut recall_source(), &Limits::default()).unwrap();
    (dir, home)
}

#[test]
fn cli_recall_reports_bundles() {
    let (_dir, home) = registered_and_recall_synced();
    let out = rui_home(
        home.path(),
        &[
            "recall",
            "--source",
            "taisan-fixture",
            "--invariant",
            "inv-2",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env = envelope(&out);
    assert_eq!(env["schema_version"], "rui-output/1");
    assert_eq!(env["query"]["command"], "recall");
    assert_eq!(env["query"]["invariant"], "inv-2");
    assert_eq!(env["answer"]["status"], "answered");
    assert_eq!(env["bundles"].as_array().unwrap().len(), 1);
    assert_eq!(env["bundles"][0]["match"], "invariant");
    assert_eq!(env["last_sync"], "checkpoint-recall");
}

#[test]
fn cli_recall_never_synced_is_unanswerable() {
    let (_dir, home) = init_home();
    let source_cfg = _dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let out = rui_home(
        home.path(),
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            "/bin/true",
            "--config",
            source_cfg.to_str().unwrap(),
            "--db",
            source_cfg.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let out = rui_home(
        home.path(),
        &[
            "recall",
            "--source",
            "taisan-fixture",
            "--category",
            "contract-mismatch",
        ],
    );
    assert!(out.status.success());
    let env = envelope(&out);
    assert_eq!(env["answer"]["status"], "unanswerable");
    assert!(env["bundles"].as_array().unwrap().is_empty());
}

// ---- R3 explain: record detail with provenance -------------------------

fn explain_report(home: &Home, record: &str) -> query::HistoryReport {
    query::explain(
        &reader(home),
        &home.path().join("objects/sha256"),
        &query::ExplainQuery { record },
    )
    .unwrap()
}

#[test]
fn explain_reports_typed_record_edges_and_resolvable_artifact() {
    let (_dir, home) = synced_home(&mut populated_source());
    let report = explain_report(&home, "repair-a");

    let bundle = &report.bundles[0];
    let record = &bundle["record"];
    assert_eq!(record["source_id"], "repair-a");
    assert_eq!(record["revision"], "r1");
    assert_eq!(record["revision_seq"], 1);
    assert_eq!(record["role"], "node");
    // The typed view: a failed remediation attempt with its provenance.
    let node = &record["node"];
    assert!(node["data"]["Remediation"].is_object(), "{node}");
    assert_eq!(node["provenance"]["assertion"], "Observed");
    assert_eq!(node["data"]["Remediation"]["status"], "Failed");

    // Its cited fragment resolves against the stored artifact bytes.
    let artifacts = bundle["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0]["artifact_id"], "observations");
    assert_eq!(artifacts[0]["resolution"], "resolvable");
    assert_eq!(artifacts[0]["locator"]["JsonPointer"], "/repair-a/r1");

    // Exactly the asserted edges touching repair-a.
    let edges = bundle["edges"].as_array().unwrap();
    let kinds: Vec<&str> = edges
        .iter()
        .map(|e| e["from"]["source_id"].as_str().unwrap())
        .collect();
    assert!(
        edges.iter().any(|e| {
            e["edge"]["kind"] == "Validates"
                && e["from"]["source_id"] == "check-a"
                && e["to"]["source_id"] == "repair-a"
        }),
        "{kinds:?}"
    );
    assert!(
        edges.iter().any(|e| {
            e["edge"]["kind"] == "HasRemediation" && e["to"]["source_id"] == "repair-a"
        }),
        "{kinds:?}"
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Answered);
    // The fixture's history-boundary gap does not threaten the present
    // record — it surfaces as a warning, never a missing condition.
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("history before seq")),
        "{:?}",
        report.warnings
    );
    assert!(
        !report
            .missing_conditions
            .iter()
            .any(|m| m.contains("history before seq"))
    );
}

#[test]
fn explain_edgeless_record_returns_empty_edges() {
    let (_dir, home) = synced_home(&mut explain_source());
    let report = explain_report(&home, "f-plain");

    let bundle = &report.bundles[0];
    assert_eq!(bundle["record"]["source_id"], "f-plain");
    assert_eq!(
        bundle["edges"].as_array().unwrap().len(),
        0,
        "edge field must be present and empty"
    );
    assert_eq!(bundle["artifacts"][0]["resolution"], "resolvable");
    // f-plain's round reference points outside the exported history —
    // the stored record is shown, but connectivity claims stay honest.
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("outside the exported history"))
    );
}

#[test]
fn explain_absent_artifact_is_distinguished() {
    let (_dir, home) = synced_home(&mut explain_source());
    let report = explain_report(&home, "f-orphan");

    let bundle = &report.bundles[0];
    assert_eq!(bundle["artifacts"][0]["resolution"], "absent");
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("absent"))
    );
}

#[test]
fn explain_locator_miss_is_unresolvable_not_resolvable() {
    // Digest-verified bytes are not enough: a JsonPointer naming no
    // fragment in the artifact must not report `resolvable`.
    let mut value: Value = serde_json::from_slice(&doc("retrieval/explain.json")).unwrap();
    let entities = value["envelope"]["result"]["entities"]
        .as_array_mut()
        .unwrap();
    let rec = entities
        .iter_mut()
        .find(|e| e["source_id"] == "f-plain")
        .unwrap();
    let mut body: Value = serde_json::from_str(rec["body_json"].as_str().unwrap()).unwrap();
    body["source_refs"][0]["locator"]["pointer"] = serde_json::json!("/no-such-fragment");
    let body_json = format!("{}\n", serde_json::to_string(&body).unwrap());
    rec["body_json"] = serde_json::json!(body_json.clone());
    rec["body_sha256"] = serde_json::json!(rui::protocol::sha256(body_json.as_bytes()));
    let mut source = FixtureSource::new();
    source.push_export_doc(serde_json::to_vec(&value).unwrap());
    source.push_artifact(
        "observations",
        doc("artifacts/fetch-observations.json"),
        fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    let (_dir, home) = synced_home(&mut source);

    let report = explain_report(&home, "f-plain");
    let bundle = &report.bundles[0];
    assert_eq!(bundle["artifacts"][0]["resolution"], "unresolvable");
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("unresolvable")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn explain_older_revision_gap_warns_but_uncommitted_revision_gaps() {
    // A revision-scoped gap only threatens the answer when it can hide
    // evidence the answer uses: `latest` itself or a revision that
    // never committed. A gap on a committed older revision is a
    // warning — the same in-scope rule history/recall apply.
    let mut source = populated_source();
    let (_dir, home) = synced_home(&mut source);

    // Delta carrying two revision gaps on finding-a: r1 is committed
    // (latest is r2); r9 never arrived.
    let mut delta: Value =
        serde_json::from_slice(&doc("retry/delta-after-checkpoint.json")).unwrap();
    let result = &mut delta["envelope"]["result"];
    result["entities"] = serde_json::json!([]);
    result["links"] = serde_json::json!([]);
    result["artifacts"] = serde_json::json!([]);
    let gap = |rev: &str| {
        serde_json::json!({
            "code": "not_recorded",
            "evidence_class": "body",
            "reason": format!("revision {rev} withheld"),
            "scope": {"kind": "revision", "record": {"source_id": "finding-a", "revision": rev}},
        })
    };
    result["gaps"] = serde_json::json!([gap("r1"), gap("r9")]);
    let mut delta_source = FixtureSource::new();
    delta_source.push_export_doc(serde_json::to_vec(&delta).unwrap());
    sync::sync(&home, &mut delta_source, &Limits::default()).unwrap();

    let report = explain_report(&home, "finding-a");
    assert!(
        !report
            .missing_conditions
            .iter()
            .any(|m| m.contains("finding-a@r1")),
        "{:?}",
        report.missing_conditions
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("finding-a@r1")),
        "{:?}",
        report.warnings
    );
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("finding-a@r9")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn explain_tampered_artifact_is_distinguished() {
    let (_dir, home) = synced_home(&mut populated_source());
    // Corrupt exactly the cited object: the file name stays the digest
    // but the bytes no longer hash to it.
    let cited = rui::protocol::sha256(
        &fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    let target = home.path().join("objects/sha256").join(&cited);
    fs::write(&target, b"corrupted artifact bytes").unwrap();

    let report = explain_report(&home, "repair-a");
    let bundle = &report.bundles[0];
    assert_eq!(bundle["artifacts"][0]["resolution"], "tampered");
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("tampered"))
    );
}

#[test]
fn explain_unknown_record_is_unanswerable() {
    let (_dir, home) = synced_home(&mut explain_source());
    let report = explain_report(&home, "no-such-record");

    assert_eq!(report.status, rui::output::AnswerStatus::Unanswerable);
    assert!(report.bundles.is_empty());
}

#[test]
fn explain_unknown_record_abstains_under_record_gaps() {
    // The populated snapshot declares a retained-history boundary: a
    // record could exist before it — abstain, never claim absence.
    let (_dir, home) = synced_home(&mut populated_source());
    let report = explain_report(&home, "no-such-record");

    assert_eq!(report.status, rui::output::AnswerStatus::Abstained);
    assert!(report.bundles.is_empty());
}

#[test]
fn explain_folded_record_reports_its_role() {
    let (_dir, home) = synced_home(&mut populated_source());
    // `invoke-a` folds into its run — a real record, no standalone
    // vertex; the role is itself a complete answer.
    let report = explain_report(&home, "invoke-a");

    let bundle = &report.bundles[0];
    assert_eq!(bundle["record"]["role"], "folded");
    assert!(bundle["record"]["node"].is_null());
    assert_eq!(report.status, rui::output::AnswerStatus::Answered);
    assert!(report.warnings.iter().any(|w| w.contains("folded")));
}

#[test]
fn explain_binding_record_reports_produced_edges() {
    let (_dir, home) = synced_home(&mut populated_source());
    // `binding-check-a` is a link record: its explanation is the edge it
    // produced, not a node vertex.
    let report = explain_report(&home, "binding-check-a");

    let bundle = &report.bundles[0];
    assert_eq!(bundle["record"]["role"], "link");
    // The binding record fans out to two edges: the verification
    // attachment and the repair binding — both carry its provenance.
    let edges = bundle["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 2, "{edges:?}");
    assert!(
        edges.iter().any(|e| {
            e["edge"]["kind"] == "HasVerification" && e["to"]["source_id"] == "check-a"
        })
    );
    assert!(edges.iter().any(|e| {
        e["edge"]["kind"] == "Validates"
            && e["from"]["source_id"] == "check-a"
            && e["to"]["source_id"] == "repair-a"
    }));
    assert_eq!(report.status, rui::output::AnswerStatus::Answered);
}

#[test]
fn explain_scan_cap_truncates_endpoint_resolution() {
    let (_dir, home) = synced_home(&mut populated_source());
    let run = |cap: u64| {
        query::explain_bounded(
            &reader(&home),
            &home.path().join("objects/sha256"),
            &query::ExplainQuery { record: "repair-a" },
            cap,
        )
        .unwrap()
    };
    let full = run(u64::MAX);
    let full_edges = full.bundles[0]["edges"].as_array().unwrap().len();
    assert!(full_edges > 1, "fixture must keep multiple incident edges");

    // Cap two rows short of the full scan: the edge loop resolves
    // every edge but the last before the budget check breaks it.
    let report = run(full.rows_inspected.saturating_sub(2));
    assert!(report.truncated);
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert_eq!(
        report.bundles[0]["edges"].as_array().unwrap().len(),
        full_edges - 1
    );
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("scan limit"))
    );
}

#[test]
fn explain_unrelated_ledger_growth_does_not_consume_scan_budget() {
    let (_dir, home) = synced_home(&mut populated_source());
    let small = explain_report(&home, "repair-a");
    assert!(!small.truncated);

    // More unrelated link revisions than the entire explain scan budget.
    // The old path charged them once through ledger_rows and again through
    // latest_link_seqs, truncating before endpoint resolution.
    let mut store = GraphStore::open(&home.path().join("graph")).unwrap();
    let state = store.source_state().unwrap().unwrap();
    let records: Vec<RecordRevision> = (0..2001)
        .map(|i| RecordRevision {
            source_id: format!("unrelated-link-{i:04}"),
            revision: "r1".to_string(),
            revision_seq: 1000 + i as u64,
            body_sha256: format!("{i:064x}"),
            link: Some(RecordLink {
                relation: "round_has_repair".to_string(),
                from_source_id: "unrelated-round".to_string(),
                from_revision: "r1".to_string(),
                to_source_id: format!("unrelated-repair-{i:04}"),
                to_revision: "r1".to_string(),
                tombstone: false,
            }),
        })
        .collect();
    let batch = EvidenceBatch {
        installation: InstallationId(state.installation_id.clone()),
        epoch: StoreEpoch(state.store_epoch.clone()),
        snapshot_seq: state.snapshot_seq,
        nodes: Vec::new(),
        edges: Vec::new(),
        coverage: Vec::new(),
    };
    let mut source_state = state.clone();
    source_state.record_count = records.len() as u64;
    store
        .commit(&CommitInput {
            batch: &batch,
            records: &records,
            source_state: &source_state,
        })
        .unwrap();
    drop(store);

    let large = explain_report(&home, "repair-a");
    assert_eq!(large.bundles, small.bundles);
    assert_eq!(large.status, small.status);
    assert_eq!(large.rows_inspected, small.rows_inspected);
    assert!(!large.truncated);
    assert!(large.rows_inspected < query::MAX_ROWS_SCANNED);
}

#[test]
fn explain_high_fanout_is_bounded_and_explicit() {
    let edge_count = query::MAX_ROWS_SCANNED as usize + 100;
    let (_dir, home) = init_home();
    let limits = Limits {
        records_per_page: 500,
        ..Limits::default()
    };
    sync::sync(&home, &mut explain_high_fanout_source(edge_count), &limits).unwrap();

    let report = explain_report(&home, "f-plain");
    assert!(report.truncated);
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(report.rows_inspected <= query::MAX_ROWS_SCANNED);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("scan limit reached while resolving incident edges")),
        "{:?}",
        report.missing_conditions
    );
    let edges = report.bundles[0]["edges"].as_array().unwrap();
    assert!(
        !edges.is_empty(),
        "high fan-out must retain a resolved prefix"
    );
    assert!(edges.len() < edge_count);
    for edge in edges {
        assert_eq!(edge["edge"]["provenance"]["identity"]["revision"], "r1");
        assert_eq!(edge["edge"]["provenance"]["identity"]["revision_seq"], 1);
        assert_eq!(edge["from"]["source_id"], "f-plain");
        assert_eq!(edge["from"]["revision"], "r1");
        assert_eq!(edge["to"]["source_id"], "inv-1");
        assert_eq!(edge["to"]["revision"], "r1");
    }

    let again = explain_report(&home, "f-plain");
    assert_eq!(again.bundles, report.bundles);
    assert_eq!(again.rows_inspected, report.rows_inspected);
}

/// Commit extra coverage rows into an already-synced home.
fn commit_coverage(home: &Home, coverage: Vec<rui::model::Coverage>) {
    let mut store = GraphStore::open(&home.path().join("graph")).unwrap();
    let state = store.source_state().unwrap().unwrap();
    let batch = EvidenceBatch {
        installation: InstallationId(state.installation_id.clone()),
        epoch: StoreEpoch(state.store_epoch.clone()),
        snapshot_seq: state.snapshot_seq,
        nodes: Vec::new(),
        edges: Vec::new(),
        coverage,
    };
    let mut ss = state.clone();
    ss.record_count = 0;
    store
        .commit(&CommitInput {
            batch: &batch,
            records: &[],
            source_state: &ss,
        })
        .unwrap();
}

#[test]
fn explain_coverage_over_cap_is_bounded_and_named() {
    // The coverage read shares the bounded scan: more coverage rows than
    // the whole budget must cut the coverage scan at the cap, report
    // rows within it, and name coverage — not the record — as the cause.
    let (_dir, home) = synced_home(&mut populated_source());
    commit_coverage(
        &home,
        (0..2001)
            .map(|i| rui::model::Coverage {
                class: rui::model::EvidenceClass::History,
                code: CoverageCode::RetentionExpired,
                scope: CoverageScope::History {
                    before_seq: 10_000 + i,
                },
                reason: format!("synthetic gap {i}"),
            })
            .collect(),
    );

    let report = explain_report(&home, "repair-a");
    assert!(report.truncated);
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report.rows_inspected <= query::MAX_ROWS_SCANNED,
        "rows_inspected {} exceeded the cap",
        report.rows_inspected
    );
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("scan limit reached while scanning coverage")),
        "{:?}",
        report.missing_conditions
    );
}

#[test]
fn explain_exact_fit_budget_is_not_truncated() {
    // A cap exactly equal to the full scan cost is a complete scan, not
    // a cut one — the sentinel probe must distinguish it from a real
    // truncation instead of reporting `truncated` unconditionally.
    let (_dir, home) = synced_home(&mut populated_source());
    let store = reader(&home);
    let run = |record: &str, cap: u64| {
        query::explain_bounded(
            &store,
            &home.path().join("objects/sha256"),
            &query::ExplainQuery { record },
            cap,
        )
        .unwrap()
    };
    for record in ["repair-a", "repair-b"] {
        let full = run(record, u64::MAX);
        assert!(!full.truncated, "{record}");
        let fit = run(record, full.rows_inspected);
        assert!(!fit.truncated, "{record}: exact fit reported truncated");
        assert_eq!(fit.status, rui::output::AnswerStatus::Answered, "{record}");
        assert_eq!(fit.bundles, full.bundles, "{record}");
    }

    // An edgeless record: its edge scan costs zero billed rows, so the
    // exact-fit cap reaches the scan with `remaining == 0`. Even then a
    // sentinel probe must distinguish "no incident edges" from a real
    // cut — the record keeps its (gap-explained) incomplete status but
    // must not gain a truncation it does not have.
    let (_dir2, home2) = synced_home(&mut explain_source());
    let store2 = reader(&home2);
    let full = query::explain_bounded(
        &store2,
        &home2.path().join("objects/sha256"),
        &query::ExplainQuery { record: "f-plain" },
        u64::MAX,
    )
    .unwrap();
    assert!(!full.truncated);
    let fit = query::explain_bounded(
        &store2,
        &home2.path().join("objects/sha256"),
        &query::ExplainQuery { record: "f-plain" },
        full.rows_inspected,
    )
    .unwrap();
    assert!(
        !fit.truncated,
        "edgeless record: exact fit reported truncated"
    );
    assert_eq!(fit.status, full.status);
    assert_eq!(fit.bundles, full.bundles);
}

#[test]
fn explain_link_revision_gap_is_missing_not_a_warning() {
    // A revision gap on a link record whose edges the answer presents
    // can hide a newer revision those edges were read against — the
    // presented set may be stale, so the gap is a missing condition, not
    // an unrelated-record warning.
    let (_dir, home) = synced_home(&mut populated_source());
    let full = explain_report(&home, "repair-a");
    assert_eq!(full.status, rui::output::AnswerStatus::Answered);
    let link_sid = full.bundles[0]["edges"][0]["edge"]["provenance"]["identity"]["source_id"]
        .as_str()
        .unwrap()
        .to_string();

    commit_coverage(
        &home,
        vec![rui::model::Coverage {
            class: rui::model::EvidenceClass::Relation,
            code: CoverageCode::SourceUnavailable,
            scope: CoverageScope::Revision {
                source_id: rui::model::SourceId(link_sid.clone()),
                // Names a revision that never committed — possibly newer
                // than the one the presented edges were read against.
                revision: rui::model::Revision("r999".to_string()),
            },
            reason: "link revision withheld".to_string(),
        }],
    );

    let report = explain_report(&home, "repair-a");
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains(&link_sid)),
        "missing: {:?}",
        report.missing_conditions
    );
}

#[test]
fn explain_unresolvable_artifact_is_distinguished() {
    let (_dir, home) = synced_home(&mut populated_source());
    // Replace the cited object file with a directory — the read fails
    // for a reason other than absence (ErrorKind is platform-specific,
    // e.g. IsADirectory, but never NotFound → unresolvable).
    let cited = rui::protocol::sha256(
        &fs::read(fixture_dir().join("artifacts/observations.json")).unwrap(),
    );
    let target = home.path().join("objects/sha256").join(&cited);
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();

    let report = explain_report(&home, "repair-a");
    let bundle = &report.bundles[0];
    assert_eq!(bundle["artifacts"][0]["resolution"], "unresolvable");
    assert!(
        report
            .missing_conditions
            .iter()
            .any(|m| m.contains("unresolvable"))
    );
    assert_eq!(report.status, rui::output::AnswerStatus::Incomplete);
}

fn registered_and_explain_synced() -> (tempfile::TempDir, Home) {
    let (dir, home) = init_home();
    let source_cfg = dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let out = rui_home(
        home.path(),
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            "/bin/true",
            "--config",
            source_cfg.to_str().unwrap(),
            "--db",
            source_cfg.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    sync::sync(&home, &mut explain_source(), &Limits::default()).unwrap();
    (dir, home)
}

#[test]
fn cli_explain_reports_record() {
    let (_dir, home) = registered_and_explain_synced();
    let out = rui_home(
        home.path(),
        &[
            "explain",
            "--source",
            "taisan-fixture",
            "--record",
            "f-plain",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env = envelope(&out);
    assert_eq!(env["schema_version"], "rui-output/1");
    assert_eq!(env["query"]["command"], "explain");
    assert_eq!(env["query"]["record"], "f-plain");
    // The record answers, but its unplaced round reference keeps the
    // status honest.
    assert_eq!(env["answer"]["status"], "incomplete");
    let bundle = &env["bundles"][0];
    assert_eq!(bundle["record"]["source_id"], "f-plain");
    assert!(bundle["edges"].is_array());
    assert!(bundle["artifacts"].is_array());
    assert_eq!(env["last_sync"], "checkpoint-explain");
}

#[test]
fn cli_explain_never_synced_is_unanswerable() {
    let (dir, home) = init_home();
    let source_cfg = dir.path().join("source.toml");
    fs::write(&source_cfg, "[source]\n").unwrap();
    let out = rui_home(
        home.path(),
        &[
            "source",
            "add",
            "taisan",
            "--id",
            "taisan-fixture",
            "--bin",
            "/bin/true",
            "--config",
            source_cfg.to_str().unwrap(),
            "--db",
            source_cfg.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let out = rui_home(
        home.path(),
        &["explain", "--source", "taisan-fixture", "--record", "x"],
    );
    assert!(out.status.success());
    let env = envelope(&out);
    assert_eq!(env["answer"]["status"], "unanswerable");
    assert!(env["bundles"].as_array().unwrap().is_empty());
}

#[test]
fn cli_explain_usage_errors() {
    let (_dir, home) = init_home();
    for (args, needle) in [
        (
            vec!["explain", "--source", "taisan-fixture"],
            "missing required flag(s) --record",
        ),
        (
            vec!["explain", "--record", "x"],
            "missing required flag(s) --source",
        ),
        (
            vec![
                "explain",
                "--source",
                "s",
                "--record",
                "x",
                "--finding",
                "f",
            ],
            "--finding",
        ),
        (
            vec!["explain", "--source", "s", "--record", "x", "--limit", "3"],
            "--limit",
        ),
        (
            vec!["explain", "--source", "s", "--record", "x", "extra"],
            "unrecognized argument",
        ),
    ] {
        let out = rui_home(home.path(), &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(needle),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn cut_verification_enumeration_is_unknown_not_a_known_zero() {
    // A cut binding scan that leaves a pushed bundle with an empty
    // `verifications` list is an incomplete observation, not evidence
    // that the attempt has no verification. It must carry the scan-limit
    // condition and never the definitive absence condition.
    let (_dir, home) = synced_home(&mut retrieval_source());
    let store = reader(&home);
    let full = report(&home, "rule-ledger-flaky");
    assert!(!full.truncated);
    assert_eq!(full.bundles.len(), 2);

    // Cut the last read: repair-x2's verification lookup (the bound
    // revision's `node_at` plus the retraction `current_node` check)
    // happens after its bundle has been resolved.
    let cut = query::history_bounded(
        &store,
        &HistoryQuery {
            finding: "rule-ledger-flaky",
            limit: query::DEFAULT_BUNDLES,
        },
        full.rows_inspected - 1,
    )
    .unwrap();

    assert!(cut.truncated);
    assert_eq!(cut.status, rui::output::AnswerStatus::Incomplete);
    assert!(
        cut.missing_conditions
            .iter()
            .any(|m| m.contains("scan limit reached before all verification bindings resolved")),
        "{:?}",
        cut.missing_conditions
    );
    // Suppression is per-attempt: repair-x1 was enumerated before the
    // cut and keeps its bound verification.
    let repair_x1 = cut
        .bundles
        .iter()
        .find(|b| attempt_id(b) == "repair-x1")
        .expect("repair-x1 was resolved before the cut");
    assert_eq!(repair_x1["verifications"].as_array().unwrap().len(), 1);
    let repair_x2 = cut
        .bundles
        .iter()
        .find(|b| attempt_id(b) == "repair-x2")
        .expect("repair-x2 remains visible as a bundle");
    assert!(
        repair_x2["verifications"].as_array().unwrap().is_empty(),
        "{repair_x2:?}"
    );
    assert!(
        !cut.missing_conditions
            .iter()
            .any(|m| m.contains("repair-x2") && m.contains("no recorded verification evidence")),
        "{:?}",
        cut.missing_conditions
    );
}

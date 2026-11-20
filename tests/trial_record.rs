//! Documentation contract for the R5 small-trial record.
//!
//! The record is a dated markdown file plus a sibling `rui-shadow/1`
//! JSONL evidence bundle. These tests read the committed pair and pin
//! the facts the acceptance criteria require: revision/home/scenarios,
//! per-case evidence links and reasons, the converge call-site example
//! with failure classes, fixture/live separation, and per-run timing.

use serde_json::Value;
use std::fs;
use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

const RECORD_REL_PATH: &str = "docs/trials/2026-11-20-r5-small-trial.md";

// The `git rev-parse HEAD` the trial ran under: the merge of PR #52,
// which the commits carrying this record descend from.
const RECORDED_REVISION: &str = "f0190a3abe4c39ce0aa7ec6a61f1868c413add2b";

fn record_path() -> PathBuf {
    let path = repo().join(RECORD_REL_PATH);
    assert!(
        path.is_file(),
        "expected the R5 trial record at {}, but no file exists there",
        path.display()
    );
    path
}

fn record_text() -> String {
    fs::read_to_string(record_path()).expect("read trial record")
}

fn log_path() -> PathBuf {
    let record = record_path();
    record.with_extension("jsonl")
}

fn log_records() -> Vec<Value> {
    let path = log_path();
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read evidence bundle {}: {e}", path.display()));
    let mut records = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("{}:{} is not JSON: {e}", path.display(), idx + 1));
        records.push(value);
    }
    assert!(!records.is_empty(), "evidence bundle is empty");
    records
}

fn retrieval_records() -> Vec<(usize, Value)> {
    log_records()
        .into_iter()
        .enumerate()
        .filter(|(_, r)| r["record_kind"] == "retrieval")
        .map(|(i, r)| (i + 1, r))
        .collect()
}

fn section<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let begin = text
        .find(start)
        .unwrap_or_else(|| panic!("missing section {start:?}"));
    let rest = &text[begin..];
    match rest.find(end) {
        Some(offset) => &rest[..offset],
        None => rest,
    }
}

fn table_rows<'a>(section: &'a str, prefix: &str) -> Vec<Vec<&'a str>> {
    section
        .lines()
        .filter(|line| line.starts_with(prefix))
        .map(|line| line.split('|').map(str::trim).collect())
        .collect()
}

#[test]
fn record_names_revision_home_and_scenarios() {
    let text = record_text();
    assert!(
        text.contains("## Run environment"),
        "missing run environment"
    );
    assert!(text.contains("## Home layout"), "missing home layout");
    assert!(
        text.contains("## Scenarios actually run"),
        "missing scenarios section"
    );
    let env = section(&text, "## Run environment", "## Home layout");
    let revision_row = env
        .lines()
        .find(|line| line.starts_with("| Revision"))
        .expect("run environment table lacks a Revision row");
    assert!(
        revision_row.contains(&format!("`{RECORDED_REVISION}`")),
        "Revision row does not record the trial commit {RECORDED_REVISION}: {revision_row}"
    );
    for needed in [
        "config.toml",
        "graph/",
        "objects/sha256/",
        "receipts/",
        "staging/",
        "lock",
        "target/trial-r5/work/h1-populated",
        "target/trial-r5/work/h6-retrieval",
        "target/trial-r5/work/h8-recall",
        "target/trial-r5/work/h9-never-synced",
    ] {
        assert!(text.contains(needed), "home layout missing {needed:?}");
    }
    for run in [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8a", "F8b", "F9", "F10",
    ] {
        assert!(
            text.lines()
                .any(|line| line.starts_with(&format!("| {run} |"))),
            "scenario {run} is not named in a table row"
        );
    }
}

#[test]
fn referenced_cases_link_logged_bundles() {
    let text = record_text();
    let bundle_name = log_path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let records = retrieval_records();
    assert!(!records.is_empty());

    let cases = section(&text, "### Referenced cases", "### Outcome correlation");
    assert!(
        cases.contains("Reason not helpful or caveat"),
        "referenced-cases table lacks a reason column"
    );
    let case_rows: Vec<&str> = cases
        .lines()
        .filter(|line| line.starts_with("| F"))
        .collect();
    assert_eq!(
        case_rows.len(),
        records.len(),
        "referenced-cases row count does not match the logged retrievals"
    );
    for (line, record) in &records {
        let id = record["retrieval_id"].as_str().expect("retrieval_id");
        let link = format!("]({bundle_name}#L{line})");
        let matching = case_rows
            .iter()
            .filter(|row| row.contains(&format!("`{id}`")) && row.contains(&link))
            .count();
        assert_eq!(
            matching, 1,
            "retrieval_id {id} and {link} must appear together on exactly one referenced-cases row"
        );
    }

    let rows = table_rows(cases, "| F");
    assert!(!rows.is_empty(), "referenced-cases table has no rows");
    for row in &rows {
        assert!(
            row.len() >= 9,
            "referenced-cases row is not a full table row: {row:?}"
        );
        let outcome = row[3];
        assert!(
            matches!(
                outcome,
                "`answered`" | "`empty`" | "`incomplete`" | "`stale`" | "`error`"
            ),
            "unexpected outcome cell {outcome:?} in {row:?}"
        );
        let reason = row[7];
        assert!(
            !reason.is_empty(),
            "referenced case has an empty reason/caveat cell: {row:?}"
        );
        if outcome != "`answered`" {
            assert!(
                reason != "n/a — grounded",
                "unhelpful retrieval must state a concrete reason: {row:?}"
            );
        }
    }
    for signal in [
        "sync_failed",
        "truncated: true",
        "no sync has committed",
        "nonzero_exit",
        "retracted",
        "abstained",
    ] {
        assert!(
            cases.contains(signal),
            "unhelpful reasons never mention {signal:?}"
        );
    }
}

#[test]
fn converge_example_covers_sync_retrieval_and_failures() {
    let text = record_text();
    let example = section(
        &text,
        "## Converge call-site example",
        "## Live taisan evidence",
    );
    for command in [
        "shadow_retrieval.py retrieve",
        "shadow_retrieval.py outcome",
        "rui sync",
        "rui status",
        "rui history",
        "rui recall",
    ] {
        assert!(
            example.contains(command),
            "converge example missing {command:?}"
        );
    }
    for failure in [
        "Sync failure",
        "Recall/history invocation failure",
        "spawn_failed",
        "timeout",
        "nonzero_exit",
        "unparseable_output",
        "exit 2",
        "exit 3",
        "exit 4",
        "exit 5",
    ] {
        assert!(
            example.contains(failure),
            "failure-class handling missing {failure:?}"
        );
    }
    for status in ["answered", "incomplete", "abstained", "unanswerable"] {
        assert!(
            example.contains(status),
            "answer-status handling missing {status:?}"
        );
    }
}

#[test]
fn fixture_and_live_evidence_stay_separate() {
    let text = record_text();
    let fixture = section(&text, "## Fixture evidence", "## Live taisan evidence");
    let live = section(&text, "## Live taisan evidence", "## Limitations");
    assert!(
        fixture.contains("valid"),
        "fixture evidence has no validity cells"
    );
    assert!(
        live.contains("not taken"),
        "live section must record an absent run as not taken"
    );
    for (_, record) in retrieval_records() {
        let id = record["retrieval_id"].as_str().unwrap();
        assert!(
            !live.contains(id),
            "fixture retrieval_id {id} leaked into the live section"
        );
    }
    assert!(
        !live.contains("tests/fake_taisan.py"),
        "live section must not reuse the fixture producer"
    );
    assert!(
        !fixture.contains("Live run"),
        "fixture section must not contain the live table"
    );
}

#[test]
fn timing_table_names_setup_correction_sync() {
    let text = record_text();
    let timing = section(&text, "## Run timing", "## Fixture evidence");
    assert!(timing.contains("Setup"), "timing table missing Setup");
    assert!(
        timing.contains("Correction"),
        "timing table missing Correction"
    );
    assert!(timing.contains("Sync"), "timing table missing Sync");
    let rows = table_rows(timing, "| F");
    assert!(!rows.is_empty(), "timing table has no run rows");
    for row in &rows {
        assert!(
            row.len() >= 6,
            "timing row is not a full table row: {row:?}"
        );
        for (label, cell) in [("Setup", row[2]), ("Correction", row[3]), ("Sync", row[4])] {
            assert!(!cell.is_empty(), "{label} is empty in {row:?}");
            assert!(
                cell.contains("ms") || cell.contains("not taken"),
                "{label} in {row:?} is neither measured nor explicitly not taken: {cell:?}"
            );
        }
    }
}

#[test]
fn committed_log_is_rui_shadow_1_jsonl() {
    let records = log_records();
    let mut retrievals = 0;
    let mut outcomes = 0;
    for record in &records {
        assert_eq!(
            record["schema_version"], "rui-shadow/1",
            "wrong schema version in {record}"
        );
        match record["record_kind"].as_str() {
            Some("retrieval") => {
                retrievals += 1;
                assert!(record["retrieval_id"].as_str().is_some());
                assert!(record["sync"].is_object());
                assert!(record["index"].is_object());
                assert!(record["query"].is_object());
                assert!(record["retrieval"].is_object());
            }
            Some("outcome") => {
                outcomes += 1;
                assert!(record["outcome_id"].as_str().is_some());
                assert!(record["subject"].is_object());
            }
            other => panic!("unexpected record_kind {other:?}"),
        }
    }
    assert_eq!(retrievals, retrieval_records().len());
    assert!(outcomes >= 1, "no outcome-correlation record in the bundle");
}

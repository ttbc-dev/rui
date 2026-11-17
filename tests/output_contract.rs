use rui::output::{AnswerStatus, Latency, Outcome, OutputEnvelope, RuiError, SCHEMA_VERSION};
use serde_json::{Value, json};
use std::time::Duration;

fn sample_envelope() -> OutputEnvelope {
    let mut envelope = OutputEnvelope::new(
        serde_json::from_value(json!({"category": "contract-mismatch", "limit": 5})).unwrap(),
        Some("local".to_string()),
        AnswerStatus::Answered,
    );
    envelope.last_sync = Some("2026-11-18T00:00:00Z".to_string());
    envelope.coverage = serde_json::from_value(json!({"runs": {"status": "complete"}})).unwrap();
    envelope.warnings = vec!["fixture source".to_string()];
    envelope.bundles = vec![json!({"id": "b-1"})];
    envelope.rows_inspected = 42;
    envelope.latency = Latency::from_millis(123);
    envelope
}

#[test]
fn envelope_serializes_to_golden_json() {
    let envelope = sample_envelope();
    let json = serde_json::to_string(&envelope).expect("envelope serializes");
    let expected = concat!(
        r#"{"schema_version":"rui-output/1","#,
        r#""query":{"category":"contract-mismatch","limit":5},"#,
        r#""source":"local","#,
        r#""last_sync":"2026-11-18T00:00:00Z","#,
        r#""coverage":{"runs":{"status":"complete"}},"#,
        r#""warnings":["fixture source"],"#,
        r#""answer":{"status":"answered"},"#,
        r#""bundles":[{"id":"b-1"}],"#,
        r#""missing_conditions":[],"#,
        r#""truncated":false,"#,
        r#""dropped_bundles":0,"#,
        r#""rows_inspected":42,"#,
        r#""latency":123}"#
    );
    assert_eq!(json, expected);
}

#[test]
fn answer_writes_exactly_one_json_document_to_stdout() {
    let outcome = Outcome::Answer(sample_envelope());
    let mut stdout = Vec::new();
    outcome.write_stdout(&mut stdout).unwrap();

    // from_str fails on trailing data, so a successful parse of the whole
    // buffer proves the buffer held exactly one JSON document.
    let parsed: Value = serde_json::from_slice(&stdout).expect("stdout is one JSON document");
    assert_eq!(parsed["schema_version"], json!(SCHEMA_VERSION));
    assert!(stdout.ends_with(b"\n"));
}

#[test]
fn answer_writes_nothing_to_stderr_and_error_writes_nothing_to_stdout() {
    let answer = Outcome::Answer(sample_envelope());
    let mut stderr = Vec::new();
    answer.write_stderr(&mut stderr).unwrap();
    assert!(
        stderr.is_empty(),
        "a successful answer must not write to stderr"
    );

    let failure = Outcome::Error(RuiError::source_unavailable("source down"));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    failure.write_stdout(&mut stdout).unwrap();
    failure.write_stderr(&mut stderr).unwrap();
    assert!(stdout.is_empty(), "an error must not write to stdout");
    let diagnostics = String::from_utf8(stderr).unwrap();
    assert!(diagnostics.starts_with("error:"));
    assert!(diagnostics.contains("source down"));
}

#[test]
fn exit_codes_are_mapped_from_typed_kinds() {
    let cases = [
        (RuiError::usage("u"), 2),
        (RuiError::schema("s"), 2),
        (RuiError::source_unavailable("su"), 3),
        (RuiError::source_timeout("st"), 3),
        (RuiError::store("f"), 4),
        (RuiError::busy("b"), 4),
        (RuiError::conflict("c"), 5),
        (RuiError::hash_mismatch("h"), 5),
    ];
    for (err, expected) in cases {
        assert_eq!(err.exit_code(), expected, "{err}");
        assert_eq!(Outcome::Error(err).exit_code(), expected);
    }
}

#[test]
fn every_answer_status_exits_zero() {
    for status in [
        AnswerStatus::Answered,
        AnswerStatus::Incomplete,
        AnswerStatus::Abstained,
        AnswerStatus::Unanswerable,
    ] {
        let outcome = Outcome::Answer(OutputEnvelope::new(
            serde_json::Map::new(),
            Some("local".to_string()),
            status,
        ));
        assert_eq!(outcome.exit_code(), 0, "{status:?}");
    }
}

#[test]
fn answer_status_serializes_to_contract_strings() {
    let cases = [
        (AnswerStatus::Answered, "answered"),
        (AnswerStatus::Incomplete, "incomplete"),
        (AnswerStatus::Abstained, "abstained"),
        (AnswerStatus::Unanswerable, "unanswerable"),
    ];
    for (status, expected) in cases {
        assert_eq!(serde_json::to_value(status).unwrap(), json!(expected));
    }
}

#[test]
fn envelope_new_defaults_serialize_in_contract_shape() {
    let envelope = OutputEnvelope::new(serde_json::Map::new(), None, AnswerStatus::Abstained);
    let json = serde_json::to_string(&envelope).expect("envelope serializes");
    let expected = concat!(
        r#"{"schema_version":"rui-output/1","#,
        r#""query":{},"#,
        r#""source":null,"#,
        r#""last_sync":null,"#,
        r#""coverage":{},"#,
        r#""warnings":[],"#,
        r#""answer":{"status":"abstained"},"#,
        r#""bundles":[],"#,
        r#""missing_conditions":[],"#,
        r#""truncated":false,"#,
        r#""dropped_bundles":0,"#,
        r#""rows_inspected":0,"#,
        r#""latency":0}"#
    );
    assert_eq!(json, expected);
}

#[test]
fn latency_serializes_as_milliseconds() {
    assert_eq!(
        serde_json::to_value(Latency::from(Duration::from_millis(1500))).unwrap(),
        json!(1500)
    );
    assert_eq!(
        serde_json::to_value(Latency::from(Duration::from_secs(2))).unwrap(),
        json!(2000)
    );
}

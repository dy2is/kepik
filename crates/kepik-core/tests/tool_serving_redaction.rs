//! F.3 tool-serving redaction parity battery (port of `tests/test_addendum_f.py`
//! serving cases + the oracle byte-parity fixture).
//!
//! Hermetic: disposable tempdir homes, no daemon, no network, no live state.
//! The serving policy is exercised through the public `tools::redact` API and
//! the real journal boundary / memory consumers, never a private seam.

use kepik_core::memory::file_slate::FileSlate;
use kepik_core::memory::knowledge::{KnowledgeLedger, ReadRecordOptions};
use kepik_core::storage::redaction::{PATTERN_MARKER, SECRET_SPAN_MARKER, TOOL_TEXT_NOTE_PREFIX};
use kepik_core::tools::redact::{redact_tool_text, redact_tool_text_with};
use kepik_core::Journal;
use serde_json::{json, Value};
use tempfile::tempdir;

const FIXTURE: &str = include_str!("fixtures/tool_serving_redaction_cases.json");

/// The checked-in fixture stores credential-shaped tokens as placeholders so it
/// passes `scripts/fixture_scan.py` hygiene. Expand them back to the exact
/// synthetic oracle values before exercising the serving policy. These are
/// synthetic test tokens, never real credentials.
fn expand_placeholders(text: &str) -> String {
    text.replace("<BEARER>", "abcdefghijklmnopqrstuvwx")
        .replace("<SK>", "abcdefghijklmnop1234")
        .replace("<SKUP>", "ABCDEFGHIJKLMNOPQRST")
        .replace("<KEYTYPE>", "RSA")
}

#[test]
fn serving_policy_matches_oracle_fixture_byte_for_byte() {
    // Generated from the frozen oracle (syscalls.redact_tool_text) over a matrix
    // of inputs x knob states. The explicit-flag core pins both states without
    // racing on the process-global env var.
    let manifest: Value = serde_json::from_str(FIXTURE).unwrap();
    assert_eq!(manifest["schema"], "kepik.compat.tool-serving/1");
    let cases = manifest["cases"].as_array().unwrap();
    assert!(
        cases.len() >= 26,
        "fixture matrix must cover both knob states"
    );
    for case in cases {
        let input = expand_placeholders(case["input"].as_str().unwrap());
        let expected_text = expand_placeholders(case["text"].as_str().unwrap());
        let enabled = case["patterns_enabled"].as_bool().unwrap();
        let (text, meta) = redact_tool_text_with(&input, enabled);
        assert_eq!(text, expected_text, "text case {}", case["id"]);
        assert_eq!(
            Value::Object(meta),
            case["meta"],
            "meta case {}",
            case["id"]
        );
    }
}

#[test]
fn serving_policy_is_idempotent_public() {
    for enabled in [false, true] {
        let input = "a [secret]x[/secret] sk-abcdefghijklmnop1234 b";
        let once = redact_tool_text_with(input, enabled).0;
        let twice = redact_tool_text_with(&once, enabled).0;
        assert_eq!(once, twice, "re-serving must not stack a second note");
        assert_eq!(once.matches(TOOL_TEXT_NOTE_PREFIX).count(), 1);
    }
    // The env wrapper agrees with the explicit core for the current knob state.
    let input = "[secret]x[/secret] sk-abcdefghijklmnop1234";
    let enabled = kepik_core::storage::redaction::tool_text_redaction_enabled();
    assert_eq!(
        redact_tool_text(input),
        redact_tool_text_with(input, enabled)
    );
}

#[test]
fn assistant_arguments_are_scrubbed_at_the_journal_boundary() {
    // F.3 (test_f3_journal_keeps_non_file_fields_redacted): dropping tool-text
    // redaction must not open the other fields. The engine emits assistant
    // tool_call arguments verbatim; the boundary fully scrubs them (value ->
    // oracle marker, key KEPT — there is no key-name policy in the oracle).
    let dir = tempdir().unwrap();
    let mut journal = Journal::new(dir.path(), "session").unwrap();
    let secret = format!("sk-{}", "a".repeat(32));
    journal
        .emit(
            "assistant",
            json!({
                "text": "hello",
                "tool_calls": [{
                    "id": "c", "name": "write",
                    "arguments": {"content": secret, "api_key": secret}
                }],
            }),
        )
        .unwrap();
    let events = journal.read_all().unwrap();
    let arguments = &events[0].get("tool_calls").unwrap()[0]["arguments"];
    assert_eq!(arguments["content"], PATTERN_MARKER);
    assert_eq!(arguments["api_key"], PATTERN_MARKER);
    assert!(arguments.get("content").is_some(), "keys are kept");
    assert!(!serde_json::to_string(arguments).unwrap().contains(&secret));
}

#[test]
fn served_secret_span_marks_slate_and_knowledge_redacted() {
    // F.3 (test_f3_user_secret_marker_still_redacted_and_announced): the serving
    // marker/note must stop the slate/ledger promising byte-identity. Both
    // consumers already match the oracle markers; this pins that the serving
    // output triggers them end-to-end.
    let workspace = tempdir().unwrap();
    let path = workspace.path().join("notes.md");
    std::fs::write(&path, "before [secret]payload[/secret] after\n").unwrap();
    let served = redact_tool_text_with("before [secret]payload[/secret] after", false).0;
    assert!(served.contains(SECRET_SPAN_MARKER));
    assert!(served.contains("NOT byte-identical"));
    assert!(!served.contains("payload"));

    let mut slate = FileSlate::new(workspace.path()).unwrap();
    slate.record_content(&path, &served);
    assert!(
        slate.state_block().contains("redacted"),
        "slate must mark the served view redacted"
    );

    let mut ledger = KnowledgeLedger::new(workspace.path()).unwrap();
    let entry = ledger.record_file_read(
        "notes.md",
        &served,
        ReadRecordOptions {
            offset: 1,
            limit: 2000,
            full: true,
            file_sig: None,
            event_n: json!(0),
            turn: None,
        },
    );
    assert!(entry.redacted, "knowledge entry must be flagged redacted");
    assert!(entry.coverage.contains("redacted"));
}

//! Leak-contract tests for the public diagnostics report.
//!
//! The report is meant to be pasted into a PUBLIC issue, so these tests pin the
//! privacy property rather than the formatting: a hostile journal may make the
//! builder refuse, but if it produces a report then no offending literal may
//! survive in the Markdown body or in the prefilled issue URL.
//!
//! Rows are constructed directly (`JournalEvent { fields }`, the pattern used
//! by `w23_m7_steering.rs`) instead of through `Journal::emit`: the journal
//! boundary already scrubs every emitted row, which would remove the literals
//! before the report ever sees them and turn these tests into tautologies.

use kepik_core::diagnostics::report::{build, ReportInput, ReportOutcome};
use kepik_core::journal::JournalEvent;
use serde_json::{json, Value};

/// Builds journal rows the way the engine writes them: an open-world JSON
/// object carrying `kind` and `n` next to the payload fields.
fn events(rows: &[(&str, Value)]) -> Vec<JournalEvent> {
    rows.iter()
        .enumerate()
        .map(|(index, (kind, fields))| {
            let mut fields = fields.as_object().unwrap().clone();
            fields.insert("kind".into(), json!(kind));
            fields.insert("n".into(), json!(index + 1));
            JournalEvent { fields }
        })
        .collect()
}

fn report(events: &[JournalEvent], model: &str, session_id: &str) -> ReportOutcome {
    build(ReportInput {
        version: "0.6.0",
        os: "linux",
        arch: "x86_64",
        model,
        session_id,
        events,
    })
}

/// `AKIA1234` is too short for the AKIA pattern and absent from the diagnostics
/// marker list, so only `contains_secret_pattern` sees it. Removing that guard
/// publishes the literal.
#[test]
fn the_pattern_detector_alone_can_refuse_a_report() {
    let outcome = build(ReportInput {
        version: "0.6.0",
        os: "linux",
        arch: "AKIA1234",
        model: "fixture-model",
        session_id: "s_fixture",
        events: &[],
    });
    match outcome {
        ReportOutcome::Refused { .. } => {}
        ReportOutcome::Ready {
            markdown,
            issue_url,
        } => panic!("AKIA1234 must refuse the report, not ship it: {markdown} | {issue_url}"),
    }
}

/// `[secret]…[/secret]` is invisible to `contains_secret_pattern` but the
/// diagnostics redactor rewrites it, so only the stability guard sees it.
#[test]
fn the_stability_guard_alone_can_refuse_a_report() {
    let outcome = build(ReportInput {
        version: "0.6.0",
        os: "linux",
        arch: "[secret]hunter2[/secret]",
        model: "fixture-model",
        session_id: "s_fixture",
        events: &[],
    });
    match outcome {
        ReportOutcome::Refused { .. } => {}
        ReportOutcome::Ready {
            markdown,
            issue_url,
        } => panic!("a secret span must refuse the report: {markdown} | {issue_url}"),
    }
}

/// `darwin` contains `win`, so an ordered-wrong substring check reported a Mac
/// as Windows. The allowlist must not lie about the platform.
#[test]
fn darwin_is_reported_as_macos_not_windows() {
    let outcome = build(ReportInput {
        version: "0.6.0",
        os: "darwin",
        arch: "aarch64",
        model: "fixture-model",
        session_id: "s_fixture",
        events: &[],
    });
    let markdown = match outcome {
        ReportOutcome::Ready { markdown, .. } => markdown,
        ReportOutcome::Refused { reason } => {
            panic!("a benign empty session must be ready: {reason}")
        }
    };
    assert!(
        markdown.contains("`macos`"),
        "darwin must be reported as macos: {markdown}"
    );
    assert!(
        !markdown.contains("`windows`"),
        "darwin is not windows: {markdown}"
    );
}

/// Everything the builder returned, refusal reason included.
fn output(outcome: &ReportOutcome) -> String {
    match outcome {
        ReportOutcome::Ready {
            markdown,
            issue_url,
        } => format!("{markdown}\n{issue_url}"),
        ReportOutcome::Refused { reason } => reason.clone(),
    }
}

/// The invariant every hostile case shares: whatever came out, the literal did
/// not. A `Refused` outcome satisfies it by producing no body at all.
fn assert_absent(outcome: &ReportOutcome, literals: &[&str]) {
    let out = output(outcome);
    for literal in literals {
        assert!(
            !out.contains(literal),
            "report leaked {literal:?}; output was:\n{out}"
        );
    }
    if let ReportOutcome::Ready { issue_url, .. } = outcome {
        assert_url_is_one_query(issue_url);
    }
}

fn assert_url_is_one_query(issue_url: &str) {
    assert!(
        issue_url.starts_with("https://github.com/dy2is/kepik/issues/new?"),
        "unexpected issue URL: {issue_url}"
    );
    assert!(
        issue_url.len() < 8000,
        "prefilled issue URL is {} chars: {issue_url}",
        issue_url.len()
    );
    // A query separator is the only place a raw `&` may appear. Any other `&`
    // is an injected field: the builder failed to percent-encode user text.
    const QUERY_KEYS: [&str; 8] = [
        "template=",
        "title=",
        "labels=",
        "platform=",
        "version=",
        "model=",
        "issue=",
        "logs=",
    ];
    for (offset, _) in issue_url.match_indices('&') {
        let rest = &issue_url[offset + 1..];
        assert!(
            QUERY_KEYS.iter().any(|key| rest.starts_with(key)),
            "raw `&` outside a query separator in: {issue_url}"
        );
    }
}

// ==== 1. secret shapes =====================================================

const SECRETS: [&str; 5] = [
    "password=hunter2",
    "db_password=p@ssw0rd!",
    "aws_secret_access_key=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    "postgres://admin:s3cr3t@db.internal.example:5432/prod",
    "sk-live-ABC123456789",
];

#[test]
fn secret_shaped_payloads_never_reach_the_report() {
    for secret in SECRETS {
        // One secret per row, in every payload field a naive builder might
        // copy: the prompt, the tool result, and the provider error message.
        let rows = events(&[
            ("user", json!({"text": format!("please use {secret}")})),
            (
                "tool_result",
                json!({
                    "call_id": "call_1_0",
                    "tool": "read",
                    "status": "succeeded",
                    "text": format!("stdout: {secret}"),
                }),
            ),
            (
                "error",
                json!({
                    "stage": "provider",
                    "classification": "protocol",
                    "text": format!("request failed: {secret}"),
                }),
            ),
        ]);
        let outcome = report(&rows, "fixture-model", "s_fixture");
        assert_absent(&outcome, &[secret]);
    }
}

// ==== 2. tool bodies =======================================================

#[test]
fn tool_result_bodies_never_reach_the_report() {
    let rows = events(&[(
        "tool_result",
        json!({
            "call_id": "call_1_0",
            "tool": "read",
            "status": "succeeded",
            "text": "file body: UNIQUE_BODY_MARKER_9f3a",
        }),
    )]);
    let outcome = report(&rows, "fixture-model", "s_fixture");
    assert_absent(&outcome, &["UNIQUE_BODY_MARKER_9f3a"]);
}

// ==== 3. absolute paths and hostnames ======================================

#[test]
fn absolute_paths_and_hostnames_never_reach_the_report() {
    let path = r"C:\Users\Dysis\Documents\secret-project\auth.rs";
    let host = "marty-workstation.local";
    let rows = events(&[
        (
            "error",
            json!({
                "stage": "tool",
                "classification": "io",
                "text": format!("failed to read {path} on {host}"),
            }),
        ),
        (
            "tool_result",
            json!({
                "call_id": "call_1_0",
                "tool": "read",
                "status": "failed",
                "text": format!("{path}: permission denied"),
            }),
        ),
    ]);
    let outcome = report(&rows, "fixture-model", "s_fixture");
    assert_absent(&outcome, &[path, host, "Dysis"]);
}

// ==== 4. session id ========================================================

#[test]
fn raw_session_id_is_replaced_by_a_fingerprint() {
    let session_id = "s_afd0f8a194034f66857e226701d3fd10";
    let rows = events(&[("turn_start", json!({"turn_id": "t1"}))]);
    let outcome = report(&rows, "fixture-model", session_id);
    assert_absent(&outcome, &[session_id]);
}

// ==== 5. model id ==========================================================

#[test]
fn model_identifier_details_never_reach_the_report() {
    let model = "ft:gpt-4o:acme-internal::9xYzAbC";
    let rows = events(&[("turn_start", json!({"model": model}))]);
    let outcome = report(&rows, model, "s_fixture");
    assert_absent(&outcome, &[model, "acme-internal", "9xYzAbC"]);
}

// ==== 6. URL shape =========================================================

#[test]
fn prefilled_issue_url_is_one_encoded_query() {
    let rows = events(&[
        ("user", json!({"text": "why did the turn stall?"})),
        ("turn_end", json!({"reason": "stalled"})),
    ]);
    match report(&rows, "fixture-model", "s_fixture") {
        ReportOutcome::Ready { issue_url, .. } => assert_url_is_one_query(&issue_url),
        // A benign journal has nothing to refuse: no URL means no contract.
        ReportOutcome::Refused { reason } => {
            panic!("benign report was refused: {reason}")
        }
    }
}

// ==== 7. size ==============================================================

#[test]
fn long_journal_stays_within_the_body_budget() {
    let rows: Vec<(&str, Value)> = (0..2000)
        .map(|index| ("user", json!({"text": format!("row {index}")})))
        .collect();
    let events = events(&rows);
    match report(&events, "fixture-model", "s_fixture") {
        ReportOutcome::Ready { markdown, .. } => {
            let chars = markdown.chars().count();
            assert!(chars < 6000, "markdown is {chars} chars");
        }
        ReportOutcome::Refused { reason } => {
            panic!("benign 2000-row journal was refused: {reason}")
        }
    }
}

// ==== 8. truth =============================================================

#[test]
fn last_turn_end_reason_is_reported_truthfully() {
    let rows = events(&[
        ("turn_start", json!({"turn_id": "t1"})),
        ("turn_end", json!({"reason": "done"})),
        ("turn_start", json!({"turn_id": "t2"})),
        ("turn_end", json!({"reason": "stalled"})),
    ]);
    match report(&rows, "fixture-model", "s_fixture") {
        ReportOutcome::Ready { markdown, .. } => {
            assert!(
                markdown.contains("stalled"),
                "markdown did not name the stall:\n{markdown}"
            );
        }
        ReportOutcome::Refused { reason } => {
            panic!("benign stalled journal was refused: {reason}")
        }
    }
}

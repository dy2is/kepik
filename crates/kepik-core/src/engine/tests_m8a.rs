//! M8a — completion-review policy over the no-calls terminal.
//!
//! Every engine-level test drives the SAME shape: a loopback main provider
//! (chat protocol) and a second loopback REVIEW provider (Responses protocol,
//! which accepts the explicit `max_output_tokens` the seam sends). The review
//! is turned on per test through the cfg(test) `Engine::with_review` builder;
//! the last test pins the default-OFF construction bytes.
//!
//! Verify conventions:
//! - `review` journal rows exist ONLY when the billed path ran (or the
//!   context gate tripped); the static gates journal no review row;
//! - review calls never journal `provider_request` rows (Python bills them
//!   on the client counter only), so "no extra provider request" is asserted
//!   both on the review fixture's request count AND on the provider_request
//!   journal rows;
//! - a non-`done` turn-end reason projects to `Failed` (`engine_event.rs`
//!   mapping); the terminal observation follows the projection.

use super::*;
use crate::engine::tests::{Response, ScriptedProvider};
use crate::engine_event::{PhaseObservation, TurnPhase};
use crate::journal::{Journal, JournalEvent};
use crate::provider::{ProviderClient, ProviderProtocol, ToolCall};
use crate::tools::{ToolCallEnvelope, ToolResult, ToolStatus};
use serde_json::{json, Value};
use std::pin::Pin;
use std::time::Duration;
use tempfile::{tempdir, TempDir};
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(5);

// ---- loopback fixtures ------------------------------------------------------

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn tool(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "function": {"name": name, "arguments": arguments.to_string()}})
}

/// Chat-protocol batch answer: the tool-call frames, then the finalizer.
fn tool_stream(calls: Vec<Value>) -> String {
    let mut body = String::new();
    for (index, call) in calls.iter().enumerate() {
        let mut call = call.clone();
        call["index"] = json!(index);
        body += &frame(json!({"choices": [{"delta": {"tool_calls": [call]}}]}));
    }
    body + &frame(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}))
        + "data: [DONE]\n\n"
}

/// Chat-protocol final answer.
fn chat_answer(text: &str) -> Response {
    Response::sse(
        frame(json!({"choices": [{"delta": {"content": text}}]}))
            + &frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}))
            + "data: [DONE]\n\n",
    )
}

/// Responses-protocol answer (the protocol the review seam uses).
fn responses_answer(text: &str) -> Response {
    Response::sse(
        frame(json!({"type": "response.output_text.delta", "delta": text}))
            + &frame(json!({"type": "response.completed", "response": {
                "status": "completed",
                "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5},
            }})),
    )
}

fn review_contract(verdict: &str, reason: &str, next_step: &str) -> Response {
    responses_answer(
        &json!({
            "verdict": verdict,
            "reason": reason,
            "next_step": next_step,
        })
        .to_string(),
    )
}

fn exec_batch(cmd: &str) -> Response {
    Response::sse(tool_stream(vec![tool("e1", "exec", json!({"cmd": cmd}))]))
}

// ---- deterministic, receipt-free tool host ----------------------------------

/// A host that NEVER executes anything: it is not receipt-owning, so the
/// engine journals the `action`/`tool_result` rows from the synthetic
/// results this struct returns. `exec` receipts carry the configured text
/// and `meta.exit_code` so the verified-skip decision reads real rows.
struct ScriptedHost {
    exec_text: String,
    exec_exit: i64,
}

impl ToolHost for ScriptedHost {
    fn owns_receipts(&self) -> bool {
        false
    }

    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
        let envelope = ToolCallEnvelope::from_provider(call, "m8a");
        Box::pin(async move {
            match call.name.as_str() {
                "exec" => {
                    let mut result = ToolResult::new(
                        &envelope,
                        ToolStatus::Succeeded,
                        true,
                        self.exec_text.clone(),
                    );
                    result.meta = json!({"exit_code": self.exec_exit});
                    result
                }
                "write" | "edit" => {
                    let path = call
                        .arguments
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let mut result = ToolResult::new(
                        &envelope,
                        ToolStatus::Succeeded,
                        true,
                        format!("wrote {path}"),
                    );
                    result.meta = json!({"diff": "+new material\n", "path": path});
                    result
                }
                _ => ToolResult::new(&envelope, ToolStatus::Succeeded, true, "ok".into()),
            }
        })
    }
}

// ---- review-enabled harness --------------------------------------------------

/// The M8a harness: a chat main provider, a Responses review provider, an
/// OPTIONAL pre-seeded journal row (todo list), and an optional turn budget.
struct ReviewHarness {
    engine: Engine,
    home: TempDir,
}

impl ReviewHarness {
    #[allow(clippy::too_many_arguments)]
    fn new(
        main: &ScriptedProvider,
        review: &ScriptedProvider,
        config: review::ReviewConfig,
        budget: Option<TurnBudget>,
        seed: Option<Value>,
        exec_text: &str,
        exec_exit: i64,
    ) -> Self {
        let home = tempdir().unwrap();
        if let Some(fields) = seed {
            Journal::new(home.path(), "engine-test")
                .unwrap()
                .emit("todo", fields)
                .unwrap();
        }
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "engine-test").unwrap();
        let fs = FsTool::new(workspace.path()).unwrap();
        let client = ProviderClient::with_protocol(main.url(), "", ProviderProtocol::OpenAi);
        let host = Box::new(ScriptedHost {
            exec_text: exec_text.into(),
            exec_exit,
        });
        let mut engine = match budget {
            Some(budget) => {
                Engine::with_parts_and_budget(journal, fs, client, host, "test-model", budget)
            }
            None => Engine::with_parts(journal, fs, client, host, "test-model"),
        };
        let review_client =
            ProviderClient::with_protocol(review.url(), "", ProviderProtocol::OpenAiResponses);
        engine = engine.with_review(config, Some(review_client));
        Self { engine, home }
    }

    async fn run(&mut self) -> (Result<(), String>, Vec<EngineEvent>) {
        let mut output = Vec::new();
        let result = timeout(
            DEADLINE,
            self.engine
                .chat_events("inspect", |event| output.push(event)),
        )
        .await
        .expect("engine turn deadline")
        .map_err(|error| error.to_string());
        (result, output)
    }

    fn events(&self) -> Vec<JournalEvent> {
        Journal::open_existing(self.home.path(), "engine-test")
            .unwrap()
            .read_all()
            .unwrap()
    }

    fn projection(&self) -> TurnPhase {
        self.engine.phase_projection().unwrap().phase()
    }
}

/// The on-by-default test config: review enabled, fresh pass off (freshness
/// is enabled only in the two fresh tests), no model override, no context
/// gate, and the verbatim backoff plan shrunk to zero so the 0/1.5/6 s plan
/// cannot outlive the 5 s harness deadline.
fn base_config() -> review::ReviewConfig {
    review::ReviewConfig {
        enabled: true,
        review_model: None,
        skip_if_verified: true,
        min_diff_lines: 0,
        fresh_review: false,
        available_input: None,
        known_good_commands: Vec::new(),
        backoff_scale: 0.0,
    }
}

/// One effects-bearing turn that ends with a no-calls answer: exec echo
/// (NOT a test command, so the verified-skip never fires) then `final_text`.
async fn effects_turn(final_text: &str) -> (ScriptedProvider, ScriptedProvider) {
    let main =
        ScriptedProvider::start(vec![exec_batch("echo hello"), chat_answer(final_text)]).await;
    (main, ScriptedProvider::start(Vec::new()).await)
}

// ---- small assertion helpers -------------------------------------------------

fn rows_with_kind<'a>(events: &'a [JournalEvent], kind: &str) -> Vec<&'a JournalEvent> {
    events
        .iter()
        .filter(|event| event.kind() == Some(kind))
        .collect()
}

fn provider_request_count(events: &[JournalEvent]) -> usize {
    rows_with_kind(events, "provider_request").len()
}

fn assert_terminal_phase(output: &[EngineEvent], expected: TurnPhase) {
    assert!(
        matches!(
            output.last(),
            Some(EngineEvent::Phase(PhaseObservation { phase, .. })) if *phase == expected
        ),
        "last phase observation must be {expected:?}"
    );
}

fn model_of(body: &Value) -> &str {
    body.get("model").and_then(Value::as_str).unwrap()
}

fn max_output_tokens_of(body: &Value) -> u64 {
    body.get("max_output_tokens")
        .and_then(Value::as_u64)
        .unwrap()
}

/// The user-message payload text of a Responses request.
fn user_text(body: &Value) -> String {
    body["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "user")
        .expect("review request has a user message")["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn system_text(body: &Value) -> String {
    body["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "system")
        .expect("review request has a system message")["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

// ---- 1. parsing ---------------------------------------------------------------

#[test]
fn parse_accepts_exact_fenced_and_brace_sliced_json_and_rejects_garbage() {
    let exact = r#"{"verdict":"complete","reason":"all good","next_step":""}"#;
    let parsed = review::parse_review_json(exact).expect("exact JSON parses");
    assert_eq!(parsed["verdict"], "complete");
    let accepted = review::accept_attempt(exact).expect("exact JSON is accepted");
    assert_eq!(accepted.verdict, review::ReviewVerdict::Complete);

    let fenced = format!("```json\n{exact}\n```");
    let parsed = review::parse_review_json(&fenced).expect("fenced JSON parses");
    assert_eq!(parsed["verdict"], "complete");

    let braced = format!("prefix prose {exact} trailing prose");
    let parsed = review::parse_review_json(&braced).expect("brace-sliced JSON parses");
    assert_eq!(parsed["verdict"], "complete");
    assert_eq!(parsed["reason"], "all good");

    for garbage in ["not json", "", "no braces at all }", "prefix {unterminated"] {
        assert!(
            review::parse_review_json(garbage).is_err(),
            "{garbage:?} must be rejected"
        );
    }
}

// ---- 2. unreadable answers retry, then fall back ------------------------------

#[tokio::test]
async fn unreadable_answer_retries_with_escalating_budget_and_backoff_then_falls_back() {
    let (main, _) = effects_turn("done").await;
    let review = ScriptedProvider::start(vec![
        responses_answer("not json at all"),
        responses_answer("still not json"),
        responses_answer("again, not json"),
    ])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    let (result, output) = harness.run().await;
    result.unwrap();

    let bodies = review.finish().await;
    assert_eq!(bodies.len(), 3, "all three attempts must be billed");
    assert_eq!(
        bodies.iter().map(max_output_tokens_of).collect::<Vec<_>>(),
        vec![4096, 8192, 8192],
        "the attempt budgets escalate verbatim (review.py:375)"
    );
    for body in &bodies {
        assert_eq!(model_of(body), "test-model", "session model by default");
    }
    assert_eq!(main.finish().await.len(), 2);

    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1, "exactly one review row on the fallback");
    let review_row = reviews[0];
    assert_eq!(review_row.get("verdict"), Some(&json!("unverified")));
    assert_eq!(
        review_row.get("review_error"),
        Some(&json!(
            "attempt1: review answer is not parseable JSON | attempt2: review answer is not parseable JSON | attempt3: review answer is not parseable JSON"
        ))
    );
    assert_eq!(
        events.last().unwrap().get("reason"),
        Some(&json!("unverified"))
    );
    assert_terminal_phase(&output, TurnPhase::Failed);
    assert_eq!(harness.projection(), TurnPhase::Failed);
}

// ---- 3. the joined error carries every failed attempt --------------------------

#[tokio::test]
async fn third_attempt_failure_joins_all_errors_into_review_error() {
    let (main, _) = effects_turn("done").await;
    let review = ScriptedProvider::start(vec![
        responses_answer("unreadable"), // parse error
        responses_answer(r#"{"verdict":"needs_work","reason":"r","next_step":""}"#), // contract error
        responses_answer(r#"{"verdict":"blocked"}"#), // missing reason
    ])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1);
    assert_eq!(
        reviews[0].get("review_error"),
        Some(&json!(
            "attempt1: review answer is not parseable JSON | attempt2: needs_work review requires a concrete next step | attempt3: invalid completion review contract"
        )),
        "each attempt's error text is joined in order, Python syntax"
    );
}

// ---- 4. a needs_work without next_step is a contract failure that retries -------

#[tokio::test]
async fn needs_work_without_next_step_is_a_contract_failure_that_retries() {
    let (main, _) = effects_turn("done").await;
    let review = ScriptedProvider::start(vec![
        // Contract violation: needs_work with an empty next_step.
        responses_answer(r#"{"verdict":"needs_work","reason":"keep going","next_step":""}"#),
        review_contract("complete", "all good", ""),
    ])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    let bodies = review.finish().await;
    assert_eq!(
        bodies.len(),
        2,
        "the contract failure must not end the plan"
    );
    assert_eq!(max_output_tokens_of(&bodies[0]), 4096);
    assert_eq!(
        max_output_tokens_of(&bodies[1]),
        8192,
        "attempt 2 escalates"
    );

    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].get("verdict"), Some(&json!("complete")));
    assert!(reviews[0].get("review_error").is_none());
}

// ---- 5. no effects + open plan = static needs_work, once per gate budget ---------

#[tokio::test]
async fn no_effects_with_open_plan_mints_static_needs_work_once_per_budget() {
    let seed = json!({
        "op": "replace",
        "items": [{"id": "t1", "text": "ship the lane", "status": "pending"}],
    });
    let main = ScriptedProvider::start(vec![
        chat_answer("still working"),
        chat_answer("still working"),
        chat_answer("still working"),
    ])
    .await;
    let review = ScriptedProvider::start(Vec::new()).await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        Some(seed),
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    assert_eq!(
        main.finish().await.len(),
        3,
        "each static needs_work respins the same turn"
    );
    assert!(
        review.finish().await.is_empty(),
        "the static gate never bills a review"
    );
    let events = harness.events();
    assert!(
        rows_with_kind(&events, "review").is_empty(),
        "static needs_work journals NO review row"
    );
    let notes = rows_with_kind(&events, "note");
    assert_eq!(notes.len(), 2, "one continuation note per static verdict");
    for note in &notes {
        let text = note.get("text").and_then(Value::as_str).unwrap();
        assert!(
            text.contains("The turn ended with no executed effects while plan items stay open.")
        );
    }
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
}

// ---- 6. asks_user suppresses the continuation but the review is still journaled ---

#[tokio::test]
async fn asks_user_ending_suppresses_continuation_but_review_still_journaled() {
    let (main, _) = effects_turn("Should I continue polishing?").await;
    let review = ScriptedProvider::start(vec![review_contract(
        "needs_work",
        "The work is incomplete.",
        "Polishing is still open.",
    )])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    assert_eq!(main.finish().await.len(), 2, "no respin after the wait");
    assert_eq!(review.finish().await.len(), 1);
    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1, "the billed review row IS journaled");
    assert_eq!(reviews[0].get("verdict"), Some(&json!("needs_work")));
    let notes = rows_with_kind(&events, "note");
    assert_eq!(notes.len(), 1);
    let note = notes[0].get("text").and_then(Value::as_str).unwrap();
    assert!(
        note.contains("the turn waits for their answer instead of continuing"),
        "the wait note replaces the continuation note"
    );
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
}

// ---- 7. a passing test run verifies the turn and skips the review -----------------

#[tokio::test]
async fn verified_exec_with_negative_first_test_pass_skips_review() {
    let review = ScriptedProvider::start(Vec::new()).await;
    // The harness default exec receipt is "3 passed in 0.2s"; only the CMD
    // differs: a test command makes the receipt a verification.
    let main = ScriptedProvider::start(vec![exec_batch("cargo test"), chat_answer("done")]).await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    assert_eq!(main.finish().await.len(), 2);
    assert!(
        review.finish().await.is_empty(),
        "WP6: no billed review when a test receipt verifies"
    );
    let events = harness.events();
    assert!(rows_with_kind(&events, "review").is_empty());
    assert!(rows_with_kind(&events, "note").is_empty());
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
}

// ---- 8. a piped test run is not verification evidence -----------------------------

/// T-04 vacuous green: `cargo test | tail` reports tail's exit status, so a
/// failing suite exits 0. The visible text still reads green, and the model's
/// own narration is not evidence. The review must therefore run.
#[tokio::test]
async fn piped_test_command_does_not_skip_review() {
    let main = ScriptedProvider::start(vec![
        exec_batch("cargo test | tail -5"),
        chat_answer("done"),
    ])
    .await;
    let review = ScriptedProvider::start(vec![review_contract("complete", "all good", "")]).await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    assert_eq!(main.finish().await.len(), 2);
    assert_eq!(
        review.finish().await.len(),
        1,
        "a pipe masks the suite's status, so it cannot verify the turn"
    );
    assert_eq!(rows_with_kind(&harness.events(), "review").len(), 1);
}

// ---- 8b. a printed claim is not a test run ---------------------------------------

/// T-04 inline-eval spoof: the command only prints text that looks like a
/// test result. The receipt is green and the exit code is 0, but no test
/// program ran, so the turn is not verified and the review must run.
#[tokio::test]
async fn printed_test_claim_does_not_skip_review() {
    let main = ScriptedProvider::start(vec![
        exec_batch("echo \"cargo test: 3 passed\""),
        chat_answer("done"),
    ])
    .await;
    let review = ScriptedProvider::start(vec![review_contract("complete", "all good", "")]).await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    assert_eq!(main.finish().await.len(), 2);
    assert_eq!(
        review.finish().await.len(),
        1,
        "printing a test result is not running a test"
    );
    assert_eq!(rows_with_kind(&harness.events(), "review").len(), 1);
}

// ---- 9. a red suite string is NOT a verification receipt --------------------------

#[tokio::test]
async fn red_suite_string_3_passed_1_failed_does_not_count_as_verified() {
    // The CMD must be a test command so the verified-skip actually consults
    // the receipt; the receipt is RED ("3 passed, 1 failed"), which the
    // negative-first verification_receipt rejects. With `echo hello` the
    // skip would never engage and the test would be vacuous (caught by M08).
    let main = ScriptedProvider::start(vec![exec_batch("cargo test"), chat_answer("done")]).await;
    let review = ScriptedProvider::start(vec![review_contract("complete", "all good", "")]).await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed, 1 failed",
        0,
    );
    harness.run().await.0.unwrap();

    assert_eq!(main.finish().await.len(), 2);
    assert_eq!(
        review.finish().await.len(),
        1,
        "a red suite must NOT skip the review"
    );
    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].get("verdict"), Some(&json!("complete")));
}
// ---- 9. the fresh reviewer sees only objective+changes+answer -------------------

#[tokio::test]
async fn repeated_file_edits_advise_the_next_request_without_extra_calls() {
    let mut replies = Vec::new();
    for n in 1..=3 {
        replies.push(Response::sse(tool_stream(vec![tool(
            &format!("w{n}"),
            "write",
            json!({"path":"src/lib.rs","content":format!("// {n}")}),
        )])));
    }
    replies.push(chat_answer("Edited src/lib.rs."));
    let main = ScriptedProvider::start(replies).await;
    let review = ScriptedProvider::start(Vec::new()).await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        review::ReviewConfig::default(),
        None,
        None,
        "",
        0,
    );
    harness.run().await.0.unwrap();
    let requests = main.finish().await;
    assert_eq!(requests.len(), 4);
    for (n, request) in requests.iter().enumerate() {
        assert_eq!(request.to_string().contains("3 edit batches"), n == 3);
    }
    assert!(review.finish().await.is_empty());
}

#[tokio::test]
async fn tiny_file_change_skips_both_opted_in_review_calls() {
    let config = review::ReviewConfig {
        min_diff_lines: 2,
        fresh_review: true,
        ..base_config()
    };
    let main = ScriptedProvider::start(vec![
        Response::sse(tool_stream(vec![tool(
            "w1",
            "write",
            json!({"path":"a.txt","content":"new material"}),
        )])),
        chat_answer("Edited a.txt."),
    ])
    .await;
    let review = ScriptedProvider::start(Vec::new()).await;
    let mut harness = ReviewHarness::new(&main, &review, config, None, None, "", 0);
    harness.run().await.0.unwrap();
    assert!(review.finish().await.is_empty());
    assert_eq!(main.finish().await.len(), 2);
}

#[tokio::test]
async fn fresh_review_sees_no_conversation_and_needs_work_from_fresh_wins() {
    let config = review::ReviewConfig {
        fresh_review: true,
        ..base_config()
    };
    let main = ScriptedProvider::start(vec![
        Response::sse(tool_stream(vec![tool(
            "w1",
            "write",
            json!({"path": "src/lib.rs", "content": "fn main() {}"}),
        )])),
        chat_answer("Shall I run the tests?"),
    ])
    .await;
    let review = ScriptedProvider::start(vec![
        review_contract("complete", "The work looks finished.", ""),
        review_contract(
            "needs_work",
            "Not yet verified: tests were not run",
            "Run the test suite",
        ),
    ])
    .await;
    let mut harness = ReviewHarness::new(&main, &review, config, None, None, "3 passed in 0.2s", 0);
    harness.run().await.0.unwrap();

    let bodies = review.finish().await;
    assert_eq!(bodies.len(), 2, "contextual + fresh, exactly");
    // The contextual payload is the full work view.
    let contextual: Value = serde_json::from_str(&user_text(&bodies[0])).unwrap();
    assert!(contextual.get("evidence").is_some());
    assert!(contextual.get("plan").is_some());
    assert_eq!(contextual["proposed_answer"], "Shall I run the tests?");
    assert_eq!(system_text(&bodies[0]), review::CONTEXTUAL_SYSTEM_PROMPT);
    // The fresh payload sees NO conversation: exactly three keys, no
    // evidence/plan/done_without_evidence.
    let fresh: Value = serde_json::from_str(&user_text(&bodies[1])).unwrap();
    let mut keys = fresh
        .as_object()
        .unwrap()
        .keys()
        .map(|key| key.as_str())
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["changes", "objective", "proposed_answer"],
        "the fresh reviewer sees only objective+changes+answer"
    );
    let changes = fresh["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["tool"], "write");
    assert_eq!(changes[0]["path"], "src/lib.rs");
    assert!(changes[0]["diff"].as_str().is_some());
    assert_eq!(fresh["proposed_answer"], "Shall I run the tests?");
    assert_eq!(system_text(&bodies[1]), review::FRESH_SYSTEM_PROMPT);
    assert_eq!(
        max_output_tokens_of(&bodies[1]),
        4096,
        "one fresh call, 4096"
    );
    for body in &bodies {
        assert_eq!(model_of(body), "test-model");
    }

    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1);
    let row = reviews[0];
    assert_eq!(
        row.get("verdict"),
        Some(&json!("needs_work")),
        "fresh needs_work wins"
    );
    assert_eq!(row.get("fresh_verdict"), Some(&json!("needs_work")));
    assert_eq!(
        row.get("fresh_reason"),
        Some(&json!("Not yet verified: tests were not run"))
    );
    assert!(row
        .get("reason")
        .and_then(Value::as_str)
        .unwrap()
        .contains("found unfinished work"));
    assert_eq!(row.get("next_step"), Some(&json!("Run the test suite")));
    assert_eq!(main.finish().await.len(), 2);
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
}

// ---- 10. complete requires both reviewers to agree ------------------------------

#[tokio::test]
async fn complete_requires_both_reviewers_agree() {
    let config = review::ReviewConfig {
        fresh_review: true,
        ..base_config()
    };
    let main = ScriptedProvider::start(vec![
        Response::sse(tool_stream(vec![tool(
            "w1",
            "write",
            json!({"path": "src/lib.rs", "content": "fn main() {}"}),
        )])),
        chat_answer("done"),
    ])
    .await;
    let review = ScriptedProvider::start(vec![
        review_contract("complete", "The work looks finished.", ""),
        review_contract("complete", "objective met", ""),
    ])
    .await;
    let mut harness = ReviewHarness::new(&main, &review, config, None, None, "3 passed in 0.2s", 0);
    harness.run().await.0.unwrap();

    assert_eq!(review.finish().await.len(), 2);
    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1);
    let row = reviews[0];
    assert_eq!(row.get("verdict"), Some(&json!("complete")));
    assert_eq!(
        row.get("reason"),
        Some(&json!(
            "The work looks finished. Fresh-context review (objective+diff only) agrees."
        ))
    );
    assert_eq!(row.get("fresh_verdict"), Some(&json!("complete")));
    assert_eq!(row.get("fresh_reason"), Some(&json!("objective met")));
    assert!(
        rows_with_kind(&events, "note").is_empty(),
        "complete journals no note"
    );
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
}

// ---- 11. the context gate journals the error and never bills --------------------

#[tokio::test]
async fn context_gate_over_available_input_journals_review_with_review_error_and_no_request() {
    let config = review::ReviewConfig {
        available_input: Some(0),
        ..base_config()
    };
    let (main, _) = effects_turn("done").await;
    let review = ScriptedProvider::start(Vec::new()).await;
    let mut harness = ReviewHarness::new(&main, &review, config, None, None, "3 passed in 0.2s", 0);
    let (result, output) = harness.run().await;
    result.unwrap();

    assert!(
        review.finish().await.is_empty(),
        "the gate refuses before ANY billed request"
    );
    assert_eq!(main.finish().await.len(), 2);
    let events = harness.events();
    assert_eq!(
        provider_request_count(&events),
        2,
        "no extra provider_request"
    );
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1, "the gated fallback IS journaled");
    assert_eq!(reviews[0].get("verdict"), Some(&json!("unverified")));
    assert_eq!(
        reviews[0].get("review_error"),
        Some(&json!("review input exceeds available context"))
    );
    assert_eq!(
        events.last().unwrap().get("reason"),
        Some(&json!("unverified"))
    );
    assert_terminal_phase(&output, TurnPhase::Failed);
    assert_eq!(harness.projection(), TurnPhase::Failed);
}

// ---- 12. review calls charge the turn request budget ----------------------------

#[tokio::test]
async fn review_is_charged_to_turn_request_budget() {
    let budget = TurnBudget {
        max_steps: None,
        max_requests: Some(3),
        max_seconds: None,
    };
    let (main, _) = effects_turn("done").await;
    let review = ScriptedProvider::start(vec![review_contract(
        "needs_work",
        "open",
        "finish the open step",
    )])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        Some(budget),
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    // 2 main requests + 1 review charge = 3 >= 3: the respin is refused by
    // the REQUEST axis, which is only reachable because the review charged.
    assert_eq!(main.finish().await.len(), 2, "no third main request");
    assert_eq!(review.finish().await.len(), 1);
    let events = harness.events();
    let budgets = rows_with_kind(&events, "budget");
    assert_eq!(budgets.len(), 1);
    assert_eq!(budgets[0].get("axis"), Some(&json!("requests")));
    assert_eq!(budgets[0].get("requests"), Some(&json!(3)));
    assert_eq!(
        provider_request_count(&events),
        2,
        "review calls never journal provider_request rows"
    );
    assert_eq!(rows_with_kind(&events, "review").len(), 1);
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("budget")));
}

#[tokio::test]
async fn turn_request_budget_guards_primary_retry_and_fresh_reviews() {
    for (limit, malformed) in [(2, false), (3, true), (3, false)] {
        let (main, _) = effects_turn("done").await;
        let replies = match (limit, malformed) {
            (2, _) => vec![],
            (_, true) => vec![responses_answer("unreadable")],
            _ => vec![review_contract(
                "needs_work",
                "check the result",
                "inspect the fixture",
            )],
        };
        let review = ScriptedProvider::start(replies).await;
        let mut harness = ReviewHarness::new(
            &main,
            &review,
            review::ReviewConfig {
                fresh_review: true,
                backoff_scale: 1.0,
                ..base_config()
            },
            Some(TurnBudget {
                max_steps: None,
                max_requests: Some(limit),
                max_seconds: None,
            }),
            None,
            "command completed",
            0,
        );
        harness.engine.set_seam_hook(|seam, _| {
            assert_ne!(seam, "review_backoff", "an exhausted review cannot retry");
        });
        harness.run().await.0.unwrap();
        assert_eq!(main.finish().await.len(), 2);
        assert_eq!(review.finish().await.len(), (limit - 2) as usize);
        let rows = harness.events();
        assert_eq!(provider_request_count(&rows), 2);
        let reviews = rows_with_kind(&rows, "review");
        if limit == 2 {
            assert!(
                reviews.is_empty(),
                "a local refusal never engaged a reviewer"
            );
            assert!(rows_with_kind(&rows, "note").iter().any(|row| row
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("request budget"))));
            assert_eq!(
                rows.last().unwrap().get("reason"),
                Some(&json!("unverified"))
            );
        } else {
            assert_eq!(reviews.len(), 1);
            assert!(reviews[0].get("fresh_verdict").is_none());
            if malformed {
                let error = reviews[0].get("review_error").unwrap().as_str().unwrap();
                assert!(error.contains("attempt1"));
                assert!(!error.contains("attempt2"));
                assert_eq!(
                    rows.last().unwrap().get("reason"),
                    Some(&json!("unverified"))
                );
            } else {
                // The primary verdict continues the turn. Even a failed
                // extra fresh dispatch would increase this recorded count.
                let budgets = rows_with_kind(&rows, "budget");
                assert_eq!(budgets.len(), 1);
                assert_eq!(budgets[0].get("requests"), Some(&json!(3)));
                assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("budget")));
            }
        }
    }
}

// ---- 13. the second review in a turn returns static unverified ------------------

#[tokio::test]
async fn second_review_in_turn_returns_static_unverified() {
    let main = ScriptedProvider::start(vec![
        exec_batch("echo hello"),
        chat_answer("a1"),
        chat_answer("a2"),
        chat_answer("a3"),
    ])
    .await;
    let review = ScriptedProvider::start(vec![
        review_contract("needs_work", "r1", "s1"),
        review_contract("needs_work", "r2", "s2"),
    ])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    let (result, output) = harness.run().await;
    result.unwrap();

    assert_eq!(main.finish().await.len(), 4);
    assert_eq!(
        review.finish().await.len(),
        2,
        "never a third billed review"
    );
    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 2, "only the two billed reviews journal rows");
    assert_eq!(reviews[0].get("verdict"), Some(&json!("needs_work")));
    assert_eq!(reviews[1].get("verdict"), Some(&json!("needs_work")));
    assert_eq!(rows_with_kind(&events, "note").len(), 2);
    assert_eq!(provider_request_count(&events), 4);
    assert_eq!(
        events.last().unwrap().get("reason"),
        Some(&json!("unverified"))
    );
    assert_terminal_phase(&output, TurnPhase::Failed);
    assert_eq!(harness.projection(), TurnPhase::Failed);
}

// ---- 14. the review runs on the review model, else the session model --------------

#[tokio::test]
async fn review_run_on_review_model_from_catalog_else_session_model() {
    // Config override present (the daemon/CLI boundary resolves the catalog
    // scan and injects the winner; the crate itself never reads a catalog).
    let config = review::ReviewConfig {
        review_model: Some("review-model-42".into()),
        ..base_config()
    };
    let (main, _) = effects_turn("done").await;
    let review = ScriptedProvider::start(vec![review_contract("complete", "all good", "")]).await;
    let mut harness = ReviewHarness::new(&main, &review, config, None, None, "3 passed in 0.2s", 0);
    harness.run().await.0.unwrap();
    let bodies = review.finish().await;
    assert_eq!(model_of(&bodies[0]), "review-model-42");
    let main_requests = main.finish().await;
    assert_eq!(model_of(&main_requests[0]), "test-model");

    // No override: the session model carries the review call.
    let (main, _) = effects_turn("done").await;
    let review = ScriptedProvider::start(vec![review_contract("complete", "all good", "")]).await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();
    let bodies = review.finish().await;
    assert_eq!(model_of(&bodies[0]), "test-model");
    assert_eq!(model_of(&main.finish().await[0]), "test-model");
}

// ---- 15. review rows are ordered before any continuation note --------------------

#[tokio::test]
async fn cancelled_engaged_review_journals_signal_and_marks_coverage_partial() {
    // Both main responses carry COMPLETE usage, so coverage would be
    // complete without the cancellation signal (no false positive).
    let usage_frame = |prompt: u64, completion: u64| {
        frame(json!({"choices":[{"delta":{},"finish_reason":"stop"}],
                     "usage":{"prompt_tokens":prompt,"completion_tokens":completion,"total_tokens":prompt+completion}}))
    };
    let exec_body = {
        let mut call = tool("e1", "exec", json!({"cmd": "echo hello"}));
        call["index"] = json!(0);
        frame(json!({"choices": [{"delta": {"tool_calls": [call]}}]}))
            + &frame(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}))
            + &usage_frame(100, 10)
            + "data: [DONE]\n\n"
    };
    let answer_body = frame(json!({"choices": [{"delta": {"content": "done"}}]}))
        + &usage_frame(120, 5)
        + "data: [DONE]\n\n";
    let main =
        ScriptedProvider::start(vec![Response::sse(exec_body), Response::sse(answer_body)]).await;
    let review = ScriptedProvider::start(vec![
        review_contract("complete", "done", "").pause_after_events(1, Duration::from_secs(30))
    ])
    .await;
    let mut harness = ReviewHarness::new(&main, &review, base_config(), None, None, "hello", 0);
    let home_path = harness.home.path().to_owned();
    let cancellation = TurnCancellation::default();
    let token = cancellation.clone();
    let task = tokio::spawn(async move {
        harness
            .engine
            .chat_events_cancellable("inspect", &token, |_| {})
            .await
    });
    review.wait_for_stream_pause().await;
    cancellation.cancel();
    let turn_result = timeout(DEADLINE, task)
        .await
        .expect("cancelled review turn deadline")
        .expect("turn task join");
    assert!(
        turn_result.is_ok(),
        "a cancelled review ends the turn through the standard cancellation path: {turn_result:?}"
    );
    let events = Journal::open_existing(&home_path, "engine-test")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        events.iter().any(|e| e.kind() == Some("review_cancelled")),
        "cancelling an engaged review journals the coverage signal"
    );
    let values: Vec<Value> = events.iter().map(|e| e.to_value()).collect();
    let totals = super::observed_usage_totals(&values);
    assert!(
        totals.partial,
        "cancelled engaged review marks observed coverage partial"
    );
    // Differential: removing ONLY the cancellation signal restores
    // complete coverage on the same events (all main usages complete).
    let without_signal: Vec<Value> = values
        .iter()
        .filter(|event| event.get("kind").and_then(Value::as_str) != Some("review_cancelled"))
        .cloned()
        .collect();
    let totals_without = super::observed_usage_totals(&without_signal);
    assert!(
        !totals_without.partial,
        "without the signal the same journal is fully covered: {totals_without:?}"
    );
    // No finish(): the paused review fixture is still sleeping; Drop
    // aborts its task.
}

#[tokio::test]
async fn cancelled_during_review_backoff_after_unreadable_verdict_journals_signal() {
    // Both main responses carry COMPLETE usage (differential baseline).
    let usage_frame = |prompt: u64, completion: u64| {
        frame(json!({"choices":[{"delta":{},"finish_reason":"stop"}],
                     "usage":{"prompt_tokens":prompt,"completion_tokens":completion,"total_tokens":prompt+completion}}))
    };
    let exec_body = {
        let mut call = tool("e1", "exec", json!({"cmd": "echo hello"}));
        call["index"] = json!(0);
        frame(json!({"choices": [{"delta": {"tool_calls": [call]}}]}))
            + &frame(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}))
            + &usage_frame(100, 10)
            + "data: [DONE]\n\n"
    };
    let answer_body = frame(json!({"choices": [{"delta": {"content": "done"}}]}))
        + &usage_frame(120, 5)
        + "data: [DONE]\n\n";
    let main =
        ScriptedProvider::start(vec![Response::sse(exec_body), Response::sse(answer_body)]).await;
    // First review answer is unreadable and completes immediately; the
    // seam hook signals when the engine actually enters the backoff
    // before attempt 2, so cancellation lands deterministically inside
    // the backoff window (no sleep-based ordering).
    let review = ScriptedProvider::start(vec![responses_answer("not json at all")]).await;
    let mut config = base_config();
    config.backoff_scale = 4.0;
    let mut harness = ReviewHarness::new(&main, &review, config, None, None, "hello", 0);
    let home_path = harness.home.path().to_owned();
    let backoff_entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let entered_signal = backoff_entered.clone();
    harness.engine.set_seam_hook(move |name, attempt| {
        if name == "review_backoff" && attempt == Some("1") {
            entered_signal.notify_one();
        }
    });
    let cancellation = TurnCancellation::default();
    let token = cancellation.clone();
    let task = tokio::spawn(async move {
        harness
            .engine
            .chat_events_cancellable("inspect", &token, |_| {})
            .await
    });
    timeout(DEADLINE, backoff_entered.notified())
        .await
        .expect("engine entered the pre-retry backoff");
    cancellation.cancel();
    let turn_result = timeout(DEADLINE, task)
        .await
        .expect("cancelled backoff turn deadline")
        .expect("turn task join");
    assert!(
        turn_result.is_ok(),
        "cancellation during review backoff ends through the standard path: {turn_result:?}"
    );
    let bodies = review.finish().await;
    assert_eq!(bodies.len(), 1, "exactly one review request was received");
    let events = Journal::open_existing(&home_path, "engine-test")
        .unwrap()
        .read_all()
        .unwrap();
    let cancelled_rows: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("review_cancelled"))
        .collect();
    assert_eq!(
        cancelled_rows.len(),
        1,
        "the unreadable-but-received verdict counts as engaged: exactly one signal"
    );
    let values: Vec<Value> = events.iter().map(|e| e.to_value()).collect();
    assert!(
        super::observed_usage_totals(&values).partial,
        "with the signal, observed coverage is partial"
    );
    let without_signal: Vec<Value> = values
        .iter()
        .filter(|event| event.get("kind").and_then(Value::as_str) != Some("review_cancelled"))
        .cloned()
        .collect();
    assert!(
        !super::observed_usage_totals(&without_signal).partial,
        "without the signal the same journal is fully covered"
    );
    let _ = main.finish().await;
}

#[tokio::test]
async fn review_rows_are_ordered_before_any_continuation_note() {
    let main = ScriptedProvider::start(vec![
        exec_batch("echo hello"),
        chat_answer("a1"),
        chat_answer("a2"),
    ])
    .await;
    let review = ScriptedProvider::start(vec![
        review_contract("needs_work", "r1", "s1"),
        review_contract("complete", "done", ""),
    ])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    harness.run().await.0.unwrap();

    let events = harness.events();
    let reviews = rows_with_kind(&events, "review");
    let notes = rows_with_kind(&events, "note");
    assert_eq!(reviews.len(), 2);
    assert_eq!(notes.len(), 1);
    let review1 = events
        .iter()
        .position(|e| e.kind() == Some("review"))
        .unwrap();
    let note = events
        .iter()
        .position(|e| e.kind() == Some("note"))
        .unwrap();
    let review2 = events
        .iter()
        .rposition(|e| e.kind() == Some("review"))
        .unwrap();
    assert!(
        review1 < note,
        "the review row precedes its continuation note"
    );
    assert!(note < review2, "the note precedes the respin's review");
    let assistant_before = events[..review1]
        .iter()
        .rposition(|e| e.kind() == Some("assistant"))
        .unwrap();
    assert!(
        assistant_before < review1,
        "the reviewed answer is durable first"
    );
    assert!(notes[0]
        .get("text")
        .and_then(Value::as_str)
        .unwrap()
        .contains("Next:"));
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
}

// ---- 16. an unreachable needs_work with asks_user ends the turn -------------------

#[tokio::test]
async fn unreachable_needs_work_with_asks_user_ends_turn() {
    let (main, _) = effects_turn("Which file should I edit next?").await;
    let review = ScriptedProvider::start(vec![review_contract(
        "needs_work",
        "The work is incomplete.",
        "Keep going.",
    )])
    .await;
    let mut harness = ReviewHarness::new(
        &main,
        &review,
        base_config(),
        None,
        None,
        "3 passed in 0.2s",
        0,
    );
    let (result, output) = harness.run().await;
    result.unwrap();

    let events = harness.events();
    assert_eq!(
        main.finish().await.len(),
        2,
        "the continuation is unreachable"
    );
    assert_eq!(review.finish().await.len(), 1);
    let reviews = rows_with_kind(&events, "review");
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].get("verdict"), Some(&json!("needs_work")));
    let notes = rows_with_kind(&events, "note");
    assert_eq!(notes.len(), 1);
    let note = notes[0].get("text").and_then(Value::as_str).unwrap();
    assert!(note.contains("waits for their answer"));
    assert!(
        !note.contains("Pick up from the recorded evidence"),
        "the continuation note never lands"
    );
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
    assert_eq!(
        output
            .iter()
            .filter(|e| matches!(e, EngineEvent::TurnEnded { .. }))
            .count(),
        1
    );
    assert_terminal_phase(&output, TurnPhase::Complete);
}

// ---- 17. OFF pin: default construction journals no review, bills nothing extra ----

#[tokio::test]
async fn default_off_construction_journals_no_review_and_no_extra_request() {
    // A needs_work-SHAPED turn (effects + a non-asking final answer) through
    // the PUBLIC constructor path: with_parts leaves the review config OFF.
    let (main, _) = effects_turn("still working").await;
    let review = ScriptedProvider::start(Vec::new()).await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "engine-test").unwrap();
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(main.url(), "", ProviderProtocol::OpenAi),
        Box::new(ScriptedHost {
            exec_text: "3 passed in 0.2s".into(),
            exec_exit: 0,
        }),
        "test-model",
    );
    let mut output = Vec::new();
    timeout(
        DEADLINE,
        engine.chat_events("inspect", |event| output.push(event)),
    )
    .await
    .expect("engine turn deadline")
    .unwrap();

    assert_eq!(
        main.finish().await.len(),
        2,
        "exactly the turn's own requests"
    );
    assert!(review.finish().await.is_empty());
    let events = Journal::open_existing(home.path(), "engine-test")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        rows_with_kind(&events, "review").is_empty(),
        "no review row when OFF"
    );
    assert!(
        rows_with_kind(&events, "note").is_empty(),
        "no note row when OFF"
    );
    assert_eq!(
        provider_request_count(&events),
        2,
        "no extra provider_request"
    );
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("done")));
    assert_terminal_phase(&output, TurnPhase::Complete);
    assert_eq!(
        engine.phase_projection().unwrap().phase(),
        TurnPhase::Complete
    );
}

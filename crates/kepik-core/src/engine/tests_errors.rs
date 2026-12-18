//! H2 — typed `EngineError` (stage/progression slice) focused suite.
//!
//! The 8 named tests from the H2 brief/recon:
//!
//! 1. `engine_public_api_is_fully_typed`
//! 2. `every_error_site_maps_to_exactly_one_variant`
//! 3. `classification_corpus_matches_python_oracle`
//! 4. `error_terminals_gain_additive_stage_and_classification`
//! 5. `retry_rows_are_byte_identical_after_typing`
//! 6. `thirteen_trace_contracts_stay_byte_identical`
//! 7. `cancel_paths_still_return_ok_with_identical_rows`
//! 8. `additive_fields_are_unknown_field_tolerant_in_python_shaped_readers`
//!
//! Regression bars this suite keeps green: the pinned retry-row stage
//! (`setup`) and `provider_cancelled` stage (`stream`) asserts, the two
//! `output.last()` Phase(Failed) asserts, and H1's six phase tests. Retry
//! policy/budget/backoff, kind sequences, dense `n`, terminal reasons, and
//! error message text bytes are untouched by the typing refactor.

use super::*;
use crate::engine::tests::{Harness, Response, ScriptedProvider};
use crate::engine_error::{
    classify_provider_error, EngineError, ErrorCase, ErrorClassification, ErrorStage,
};
use crate::journal::{Journal, JournalEvent};
use crate::provider::{ProviderError, ProviderProtocol};
use crate::steering::SteeringItem;
use crate::tools::{ApprovalDecision, RuntimeToolHost, ToolHost};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(5);

const CORPUS: &str = include_str!("../../tests/fixtures/engine/error_classification_cases.json");

const CLOSED_CLASSIFICATIONS: [&str; 10] = [
    "transport",
    "rate_limit",
    "server",
    "content",
    "unknown",
    "engine",
    "tool",
    "budget",
    "cancelled",
    "journal",
];

const CLOSED_STAGES: [&str; 8] = [
    "journal",
    "setup",
    "stream",
    "completion",
    "tool",
    "budget",
    "steering",
    "terminal",
];

// ---- local loopback fixture helpers (mirror engine/tests.rs) --------------

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn tool(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "function": {"name": name, "arguments": arguments.to_string()}})
}

fn tool_stream(mut calls: Vec<Value>, reason: &str, done: bool) -> String {
    for (index, call) in calls.iter_mut().enumerate() {
        call["index"] = json!(index);
    }
    let mut body = frame(json!({"choices": [{"delta": {"tool_calls": calls}}]}));
    body += &frame(json!({"choices": [{"delta": {}, "finish_reason": reason}]}));
    if done {
        body += "data: [DONE]\n\n";
    }
    body
}

fn text_tool_stream(text: &str, calls: Vec<Value>) -> String {
    frame(json!({"choices": [{"delta": {"content": text}}]}))
        + &tool_stream(calls, "tool_calls", true)
}

fn answer(text: &str) -> Response {
    Response::sse(format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": text}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    ))
}

fn steer_item(qid: &str) -> SteeringItem {
    SteeringItem {
        qid: qid.into(),
        cqid: format!("cq{qid}"),
        text: format!("steer {qid}"),
        has_media: false,
        queued_ts: 1,
        queued_by: "test".into(),
        origin_client: None,
        origin_session: Some("engine-test".into()),
    }
}

async fn run_turn(engine: &mut Engine) -> Result<(), EngineError> {
    timeout(DEADLINE, engine.chat_events("inspect", |_| {}))
        .await
        .expect("engine turn deadline")
}

async fn collect_chat(engine: &mut Engine) -> (Result<(), String>, Vec<EngineEvent>) {
    let mut output = Vec::new();
    let result = timeout(
        DEADLINE,
        engine.chat_events("inspect", |event| output.push(event)),
    )
    .await
    .expect("engine turn deadline")
    .map_err(|error| error.to_string());
    (result, output)
}

fn kinds_of(events: &[JournalEvent]) -> Vec<&str> {
    events.iter().map(|event| event.kind().unwrap()).collect()
}

// ---- RED test 1 ------------------------------------------------------------

#[test]
fn engine_public_api_is_fully_typed() {
    let src = include_str!("../engine.rs");
    assert_eq!(
        src.matches("Box<dyn Error>").count(),
        0,
        "no Box<dyn Error> may remain in engine.rs (ToolHost field is Box<dyn ToolHost>)"
    );
    assert!(!src.contains("Err(message.into())"));
}

// ---- RED test 2: one scripted fixture per error site -----------------------

/// The setup arm: a dead endpoint fails transport at request start; after the
/// per-turn retry budget is exhausted the turn fails on the typed setup error.
async fn provider_setup_fixture() -> EngineError {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "setup-test").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "setup-test").unwrap()));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "setup-test").unwrap();
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    run_turn(&mut engine).await.unwrap_err()
}

/// The stream arm: the SSE body ends without a finish or `[DONE]`, so the
/// provider stream itself yields `Err(ProviderError::Incomplete)`.
async fn provider_stream_fixture() -> EngineError {
    let body = frame(json!({"choices": [{"delta": {"content": "partial"}}]}));
    let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
    let mut harness = Harness::new(&provider);
    let error = run_turn(&mut harness.engine).await.unwrap_err();
    let _ = provider.finish().await;
    error
}

/// The provider-reported error arm: the error event retries as server class
/// until the budget is exhausted, then fails terminally.
async fn provider_message_fixture() -> EngineError {
    let failing = "data: {\"error\":{\"message\":\"fixture failure\"}}\n\n".to_string();
    let provider = ScriptedProvider::start(vec![
        Response::sse(failing.clone()),
        Response::sse(failing.clone()),
        Response::sse(failing.clone()),
        Response::sse(failing),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let error = run_turn(&mut harness.engine).await.unwrap_err();
    let _ = provider.finish().await;
    error
}

// The `!finished` arm is defensive in this tree: every stream adapter
// synthesizes `Finish` at its completion boundary (`[DONE]`, `message_stop`,
// `response.completed`, Gemini finish reason) and yields
// `Err(ProviderError::Incomplete)` at a bare EOF, so no SSE shape reaches
// the engine with `finished == false` and no error. The variant is exercised
// through the typed contract in the site table below instead of a live turn
// (the same defensive class as `turn_failed`).

/// The abnormal-finish arm: an explicit truncation (`length`) is a failed
/// turn (P10).
async fn provider_abnormal_finish_fixture() -> EngineError {
    let body = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "x"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "length"}]})),
    );
    let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
    let mut harness = Harness::new(&provider);
    let error = run_turn(&mut harness.engine).await.unwrap_err();
    let _ = provider.finish().await;
    error
}

/// The empty-continuation arm: `tool_calls` finish with no completed calls.
/// Clean text must stream first: a text-less, call-less generation trips the
/// adapter's h168 leaked-only guard (a retried provider error) instead of
/// reaching the empty-continuation arm.
async fn provider_tool_continuation_fixture() -> EngineError {
    let provider =
        ScriptedProvider::start(vec![Response::sse(text_tool_stream("x", Vec::new()))]).await;
    let mut harness = Harness::new(&provider);
    let error = run_turn(&mut harness.engine).await.unwrap_err();
    let _ = provider.finish().await;
    error
}

/// The tool-call identity arm: a call without an id refuses the batch.
async fn tool_call_identity_fixture() -> EngineError {
    let mut idless = tool("", "read", json!({"path": "a.txt"}));
    idless.as_object_mut().unwrap().remove("id");
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![idless],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let error = run_turn(&mut harness.engine).await.unwrap_err();
    let _ = provider.finish().await;
    error
}

/// A turn may perform many tool batches before answering. Each batch
/// consumes one step regardless of the number of calls it contains.
#[tokio::test]
async fn long_tool_turn_reaches_answer_after_twelve_batches() {
    let mut responses: Vec<_> = (0..12)
        .map(|iteration| {
            Response::sse(tool_stream(
                (0..2)
                    .map(|index| {
                        tool(
                            &format!("c{iteration}_{index}"),
                            "read",
                            json!({"path": format!("{index}.txt")}),
                        )
                    })
                    .collect(),
                "tool_calls",
                true,
            ))
        })
        .collect();
    responses.push(answer("finished reading"));
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::new(&provider);
    for index in 0..2 {
        std::fs::write(
            harness.workspace.path().join(format!("{index}.txt")),
            "hello",
        )
        .unwrap();
    }
    run_turn(&mut harness.engine).await.unwrap();
    assert_eq!(provider.finish().await.len(), 13);
    let rows = harness.events();
    assert_eq!(
        rows.iter()
            .filter(|row| row.kind() == Some("tool_result"))
            .count(),
        24
    );
    assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
    assert!(rows.iter().any(|row| row.kind() == Some("assistant")
        && row.get("text") == Some(&json!("finished reading"))));
}

// ---- A-03 no-progress loop ------------------------------------------------

/// Repeat an identical effect to exercise the typed no-progress terminal.
async fn continuation_exhausted_fixture() -> EngineError {
    // Exactly three requests are served: the third identical effect trips the
    // detector. A fourth response would never be consumed, and the fixture
    // would fail its accept deadline instead of proving the early stop.
    let responses = (0..3)
        .map(|iteration| {
            Response::sse(tool_stream(
                vec![tool(
                    &format!("c{iteration}"),
                    "edit",
                    json!({"path": "a.txt", "old_str": "hello\n", "new_str": "bye\n"}),
                )],
                "tool_calls",
                true,
            ))
        })
        .collect();
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let approvals = harness.approvals.clone();
    let mut requests = approvals.subscribe();
    let allow = async {
        // Grant every effect the loop asks for; the point is that the harness
        // detects no progress, not that the effects were refused.
        for _ in 0..2 {
            let Ok(Ok(request)) = timeout(DEADLINE, requests.recv()).await else {
                break;
            };
            let _ = approvals.respond(&request.approval_id, ApprovalDecision::Allow);
        }
    };
    let (result, ()) = tokio::join!(run_turn(&mut harness.engine), allow);
    assert_eq!(provider.finish().await.len(), 3);
    result.unwrap_err()
}

#[tokio::test]
async fn repeating_an_effect_ends_the_turn_as_no_progress() {
    let message = continuation_exhausted_fixture().await.to_string();
    assert!(message.contains("no progress"), "{}", message);
    assert!(message.contains("identical arguments"), "{}", message);
}

/// The negative control: changing the arguments each iteration is progress,
/// so the turn must run to its step cap rather than report a loop.
#[tokio::test]
async fn changing_arguments_is_progress_not_a_loop() {
    let responses = (0..8)
        .map(|iteration| {
            Response::sse(tool_stream(
                vec![tool(
                    &format!("c{iteration}"),
                    "edit",
                    json!({
                        "path": "a.txt",
                        "old_str": format!("v{iteration}\n"),
                        "new_str": format!("v{}\n", iteration + 1)
                    }),
                )],
                "tool_calls",
                true,
            ))
        })
        .collect();
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::new(&provider);
    harness.engine.test_budget = Some(TurnBudget {
        max_steps: Some(8),
        max_requests: None,
        max_seconds: None,
    });
    std::fs::write(harness.workspace.path().join("a.txt"), "v0\n").unwrap();
    let approvals = harness.approvals.clone();
    let mut requests = approvals.subscribe();
    let allow = async {
        for _ in 0..8 {
            let Ok(Ok(request)) = timeout(DEADLINE, requests.recv()).await else {
                break;
            };
            let _ = approvals.respond(&request.approval_id, ApprovalDecision::Allow);
        }
    };
    let ((result, _), ()) = tokio::join!(harness.run(), allow);
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 8);
    assert_eq!(
        std::fs::read_to_string(harness.workspace.path().join("a.txt")).unwrap(),
        "v8\n"
    );
    let rows = harness.events();
    let budget = rows
        .iter()
        .find(|row| row.kind() == Some("budget"))
        .unwrap();
    assert_eq!(budget.get("axis"), Some(&json!("steps")));
    assert_eq!(budget.get("max_steps"), Some(&json!(8)));
    assert_eq!(budget.get("steps"), Some(&json!(8)));
    assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("budget")));
}

/// The steering arm: a pending item is claimed at seam A, then the
/// model-visible steering `user` append fails (a pending restore intent makes
/// the flat writer refuse), so the claim fails with its journal detail.
async fn steering_journal_failure_fixture() -> EngineError {
    let provider = ScriptedProvider::start(vec![answer("unused")]).await;
    let mut harness = Harness::new(&provider);
    harness
        .engine
        .steering_queue()
        .enqueue(steer_item("q-steer-jf"))
        .unwrap();
    let session_dir = harness.engine.journal.session_dir().to_path_buf();
    let intent_dir = session_dir.clone();
    harness.engine.set_seam_hook(move |seam, claimed| {
        if seam == "A" && claimed.is_none() {
            std::fs::write(intent_dir.join(".restore-intent.json"), "{}").unwrap();
        }
    });
    let result = run_turn(&mut harness.engine).await;
    std::fs::remove_file(session_dir.join(".restore-intent.json")).unwrap();
    let error = result.unwrap_err();
    // The non-durable port returns the item to the front: nothing was claimed.
    let restored = harness.engine.steering_queue().claim_all();
    assert_eq!(restored.len(), 1, "claim_failed must restore the item");
    assert_eq!(restored[0].qid, "q-steer-jf");
    drop(provider);
    error
}

struct SiteCase {
    id: &'static str,
    error: EngineError,
    case: ErrorCase,
    stage: &'static str,
    classification: &'static str,
}

#[tokio::test]
async fn every_error_site_maps_to_exactly_one_variant() {
    let sites = vec![
        SiteCase {
            id: "provider_setup",
            error: provider_setup_fixture().await,
            case: ErrorCase::ProviderSetup,
            stage: "setup",
            classification: "transport",
        },
        SiteCase {
            id: "provider_stream",
            error: provider_stream_fixture().await,
            case: ErrorCase::ProviderStream,
            stage: "stream",
            classification: "unknown",
        },
        SiteCase {
            id: "provider_message",
            error: provider_message_fixture().await,
            case: ErrorCase::ProviderMessage,
            stage: "stream",
            classification: "server",
        },
        SiteCase {
            // Defensive arm (no live SSE trigger; see above).
            id: "provider_incomplete",
            error: EngineError::ProviderIncomplete {
                message: "provider stream ended without a finish event".into(),
            },
            case: ErrorCase::ProviderIncomplete,
            stage: "completion",
            classification: "unknown",
        },
        SiteCase {
            id: "provider_abnormal_finish",
            error: provider_abnormal_finish_fixture().await,
            case: ErrorCase::ProviderAbnormalFinish,
            stage: "completion",
            classification: "unknown",
        },
        SiteCase {
            id: "provider_tool_continuation",
            error: provider_tool_continuation_fixture().await,
            case: ErrorCase::ProviderToolContinuation,
            stage: "completion",
            classification: "unknown",
        },
        SiteCase {
            id: "tool_call_identity",
            error: tool_call_identity_fixture().await,
            case: ErrorCase::ToolCallIdentity,
            stage: "completion",
            classification: "tool",
        },
        SiteCase {
            id: "continuation_exhausted",
            error: continuation_exhausted_fixture().await,
            case: ErrorCase::ContinuationExhausted,
            stage: "completion",
            classification: "budget",
        },
        SiteCase {
            id: "steering_journal_failure",
            error: steering_journal_failure_fixture().await,
            case: ErrorCase::Steering,
            stage: "steering",
            classification: "journal",
        },
        SiteCase {
            // The defensive `!completed` arm: kept as the C1 no-synthetic-
            // success guard (no scripted turn reaches it today).
            id: "turn_failed",
            error: EngineError::TurnFailed {
                reason: "engine continuation did not complete".into(),
            },
            case: ErrorCase::TurnFailed,
            stage: "terminal",
            classification: "engine",
        },
    ];
    assert_eq!(sites.len(), 10, "every error-site family is driven");
    for site in &sites {
        assert_eq!(
            site.error.as_case(),
            site.case,
            "site {} must map to exactly one variant",
            site.id
        );
        assert_eq!(site.error.stage().as_str(), site.stage, "site {}", site.id);
        assert_eq!(
            site.error.classification().as_str(),
            site.classification,
            "site {}",
            site.id
        );
    }
}

// ---- RED test 3: the corpus binds the Python oracle ------------------------

fn parse_python_class(text: &str) -> ErrorClassification {
    match text {
        "transport" => ErrorClassification::Transport,
        "rate_limit" => ErrorClassification::RateLimit,
        "server" => ErrorClassification::Server,
        "content" => ErrorClassification::Content,
        "unknown" => ErrorClassification::Unknown,
        other => panic!("corpus row carries an unpython class outside the oracle set: {other}"),
    }
}

/// The typed classification of one corpus `typed` shape: the exact rule the
/// engine applies at construction (provider surface via
/// [`classify_provider_error`], engine-arm rules for the completion variants).
fn classification_for_typed(typed: &Value) -> ErrorClassification {
    match typed["kind"].as_str().expect("typed kind") {
        // Transport errors cannot be constructed from the corpus (reqwest
        // errors have no public constructor); the arm is exercised end-to-end
        // by the provider_setup fixture in RED test 2.
        "transport" => ErrorClassification::Transport,
        "configuration" => classify_provider_error(&ProviderError::Configuration(
            typed["reason"].as_str().expect("reason").into(),
        )),
        "http" => classify_provider_error(&ProviderError::Http {
            retry_after: None,
            status: typed["status"].as_u64().expect("status") as u16,
            body: typed["body"].as_str().expect("body").into(),
        }),
        "protocol" => classify_provider_error(&ProviderError::Protocol(
            typed["error"].as_str().expect("error").into(),
        )),
        "incomplete" => classify_provider_error(&ProviderError::Incomplete(
            typed["error"].as_str().expect("error").into(),
        )),
        "stall" => {
            let phase = typed["phase"].as_str().expect("phase");
            assert_eq!(phase, "first content", "corpus stall phase is pinned");
            classify_provider_error(&ProviderError::Stall {
                phase: "first content",
                seconds: typed["seconds"].as_u64().expect("seconds"),
            })
        }
        // Python classifies stage=provider as a server fault; the engine's
        // ProviderMessage arm mirrors that (non-retryable-capable rules stay
        // typed, never textual).
        "provider_message" => ErrorClassification::Server,
        "provider_incomplete" | "provider_abnormal_finish" | "provider_tool_continuation" => {
            ErrorClassification::Unknown
        }
        other => panic!("corpus row carries an unknown typed kind: {other}"),
    }
}

#[test]
fn classification_corpus_matches_python_oracle() {
    let corpus: Value = serde_json::from_str(CORPUS).expect("corpus parses");
    assert_eq!(
        corpus["schema"],
        json!("kepik.engine.error-classification-corpus/1")
    );
    let rows = corpus["cases"].as_array().expect("cases array");
    assert!(
        (30..=50).contains(&rows.len()),
        "corpus size {} outside the 30-50 contract",
        rows.len()
    );
    for row in rows {
        let id = row["id"].as_str().expect("id");
        let python_class = row["python_class"].as_str().expect("python_class");
        let rust_class = row["rust_class"].as_str().expect("rust_class");
        assert!(
            CLOSED_STAGES.contains(&row["rust_stage"].as_str().expect("rust_stage")),
            "row {id}: rust_stage outside the closed stage set"
        );
        assert_eq!(
            rust_class, python_class,
            "corpus row {id} differs from the captured frozen oracle"
        );
        let expected = parse_python_class(python_class);
        let typed = row.get("typed").expect("typed shape");
        assert_eq!(
            classification_for_typed(typed),
            expected,
            "corpus row {id}: the typed path disagrees with the oracle binding"
        );
    }
}

// ---- RED test 4: additive terminal fields ----------------------------------

#[tokio::test]
async fn parent_identity_repair_preserves_failed_receipts_and_progress_once() {
    for (bad_id, progress) in [
        ("prior", "Checking the failure."),
        ("new", ""),
        ("", "Checking."),
    ] {
        let provider = ScriptedProvider::start(vec![
            Response::sse(tool_stream(
                vec![tool("prior", "read", json!({"path":"missing.txt"}))],
                "tool_calls",
                true,
            )),
            Response::sse(text_tool_stream(
                progress,
                vec![
                    tool(
                        "new",
                        "write",
                        json!({"path":"discarded.txt","content":"bad"}),
                    ),
                    tool(bad_id, "read", json!({"path":"discarded.txt"})),
                ],
            )),
            Response::sse(tool_stream(
                vec![tool("fresh", "read", json!({"path":"ok.txt"}))],
                "tool_calls",
                true,
            )),
            answer("Done."),
        ])
        .await;
        let mut harness = Harness::new(&provider);
        std::fs::write(harness.workspace.path().join("ok.txt"), "verified fixture").unwrap();
        let (result, _) = harness.run().await;
        result.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 4);
        let repair = requests[2]["messages"].to_string();
        assert!(repair.contains("missing.txt") && repair.contains("fresh unique"));
        assert!(!repair.contains("discarded.txt"));
        assert!(requests[3]["messages"]
            .to_string()
            .contains("verified fixture"));
        assert!(!harness.workspace.path().join("discarded.txt").exists());
        let events = harness.events();
        let count = |kind| events.iter().filter(|e| e.kind() == Some(kind)).count();
        assert_eq!(
            (count("action"), count("tool_result"), count("note")),
            (2, 2, 1)
        );
        if !progress.is_empty() {
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e.kind() == Some("assistant")
                        && e.get("text") == Some(&json!(progress)))
                    .count(),
                1
            );
        }
    }
}

#[tokio::test]
async fn parent_identity_repair_stops_on_second_invalid_batch_or_step_limit() {
    for (steps, count) in [(2, 2), (10, 3)] {
        let provider = ScriptedProvider::start(
            (0..count)
                .map(|i| {
                    Response::sse(tool_stream(
                        vec![tool("old", "read", json!({"path":format!("{i}.txt")}))],
                        "tool_calls",
                        true,
                    ))
                })
                .collect(),
        )
        .await;
        let mut harness = Harness::new(&provider);
        std::fs::write(harness.workspace.path().join("0.txt"), "verified fixture").unwrap();
        harness.engine = harness.engine.with_step_cap(steps);
        let error = run_turn(&mut harness.engine).await.unwrap_err();
        assert_eq!(error.as_case(), ErrorCase::ToolCallIdentity);
        assert_eq!(provider.finish().await.len(), count);
        let events = harness.events();
        assert_eq!(
            events.iter().filter(|e| e.kind() == Some("action")).count(),
            1
        );
        assert_eq!(
            events.iter().filter(|e| e.kind() == Some("note")).count(),
            count - 2
        );
    }
}

#[tokio::test]
async fn child_identity_repair_preserves_receipts_and_discards_the_whole_bad_batch() {
    for bad_id in ["old", "new", ""] {
        let provider = ScriptedProvider::start(vec![
            Response::sse(tool_stream(
                vec![tool("old", "read", json!({"path":"a.txt"}))],
                "tool_calls",
                true,
            )),
            Response::sse(tool_stream(
                vec![
                    tool("new", "read", json!({"path":"discarded.txt"})),
                    tool(bad_id, "read", json!({"path":"also-discarded.txt"})),
                ],
                "tool_calls",
                true,
            )),
            answer("## Answer\nEvidence retained."),
        ])
        .await;
        let mut harness = Harness::new(&provider);
        harness.engine = harness.engine.with_subagent_depth(1);
        std::fs::write(harness.workspace.path().join("a.txt"), "verified fixture").unwrap();
        let (result, output) = harness.run().await;
        result.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 3);
        let messages = requests[2]["messages"].to_string();
        assert!(messages.contains("verified fixture"));
        assert!(messages.contains("fresh unique"));
        assert!(!messages.contains("discarded.txt"));
        assert_eq!(
            output
                .iter()
                .filter(|event| matches!(event, EngineEvent::ToolCall { .. }))
                .count(),
            1
        );
        let events = harness.events();
        for kind in ["action", "effect_started", "tool_result", "note"] {
            assert_eq!(events.iter().filter(|e| e.kind() == Some(kind)).count(), 1);
        }
    }
}

#[tokio::test]
async fn child_identity_repair_is_bounded_by_one_and_the_step_budget() {
    for (steps, count) in [(2, 2), (10, 3)] {
        let batch = tool_stream(
            vec![tool("old", "read", json!({"path":"a.txt"}))],
            "tool_calls",
            true,
        );
        let provider =
            ScriptedProvider::start((0..count).map(|_| Response::sse(batch.clone())).collect())
                .await;
        let mut harness = Harness::new(&provider);
        harness.engine = harness.engine.with_subagent_depth(1).with_step_cap(steps);
        std::fs::write(harness.workspace.path().join("a.txt"), "verified fixture").unwrap();
        let error = run_turn(&mut harness.engine).await.unwrap_err();
        assert_eq!(error.as_case(), ErrorCase::ToolCallIdentity);
        assert_eq!(provider.finish().await.len(), count);
        let events = harness.events();
        assert_eq!(
            events.iter().filter(|e| e.kind() == Some("action")).count(),
            1
        );
        assert_eq!(
            events.iter().filter(|e| e.kind() == Some("note")).count(),
            count - 2
        );
    }
}

#[tokio::test]
async fn error_terminals_gain_additive_stage_and_classification() {
    // A live failed turn: an id-less tool call refuses the batch and produces
    // the error terminal (the defensive `!finished` arm has no live SSE
    // trigger in this tree — adapters synthesize Finish at [DONE]; its variant
    // is round-tripped below by construction).
    let mut idless = tool("", "read", json!({"path": "a.txt"}));
    idless.as_object_mut().unwrap().remove("id");
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![idless],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let error = run_turn(&mut harness.engine).await.unwrap_err();
    assert_eq!(error.as_case(), ErrorCase::ToolCallIdentity);
    let _ = provider.finish().await;

    let events = harness.events();
    let error_row = events
        .iter()
        .find(|event| event.kind() == Some("error"))
        .expect("an error terminal row");
    let keys = error_row
        .raw_fields()
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    // The durable row carries the journal envelope (n/ts/kind) plus exactly the
    // pre-H2 payload (stage/text/turn_id) and the additive classification.
    assert_eq!(
        keys,
        BTreeSet::from([
            "classification".to_string(),
            "kind".to_string(),
            "n".to_string(),
            "stage".to_string(),
            "text".to_string(),
            "ts".to_string(),
            "turn_id".to_string(),
        ]),
        "the error terminal row gains exactly the additive stage/classification pair"
    );
    assert_eq!(error_row.get("stage"), Some(&json!("completion")));
    assert_eq!(error_row.get("classification"), Some(&json!("tool")));
    // Byte-identical pre-H2 message text.
    assert_eq!(
        error_row.get("text"),
        Some(&json!(
            "missing or repeated tool call id; batch was not executed"
        ))
    );
    assert!(error_row.get("turn_id").is_some());

    // Serde roundtrip: snake_case, stable, closed vocabularies.
    let values = [
        (error.clone(), "tool_call_identity"),
        (
            EngineError::ProviderIncomplete {
                message: "provider stream ended without a finish event".into(),
            },
            "provider_incomplete",
        ),
        (
            EngineError::TurnFailed {
                reason: "engine continuation did not complete".into(),
            },
            "turn_failed",
        ),
        (
            EngineError::Steering {
                qid: "q".into(),
                detail: crate::engine_error::SteeringDetail::JournalFailure,
                source: "journal append refused: pending restore intent".into(),
            },
            "steering",
        ),
    ];
    for (value, variant) in values {
        let encoded = serde_json::to_value(&value).expect("serializes");
        assert_eq!(encoded["variant"], json!(variant));
        let decoded: EngineError = serde_json::from_value(encoded).expect("deserializes");
        assert_eq!(decoded, value, "serde roundtrip for {variant}");
    }
    assert_eq!(
        serde_json::to_value(ErrorStage::Setup).unwrap(),
        json!("setup")
    );
    assert_eq!(
        serde_json::to_value(ErrorClassification::RateLimit).unwrap(),
        json!("rate_limit")
    );
    let decoded_stage: ErrorStage =
        serde_json::from_str("\"completion\"").expect("stage roundtrip");
    assert_eq!(decoded_stage, ErrorStage::Completion);
    let decoded_class: ErrorClassification =
        serde_json::from_str("\"rate_limit\"").expect("classification roundtrip");
    assert_eq!(decoded_class, ErrorClassification::RateLimit);
}

// ---- RED test 5: retry rows stay byte-identical ----------------------------

/// Canonical form of the retry rows with volatile ids/timestamps elided.
/// Captured from the pre-H2 tree by the RED-phase golden probe
/// (`retry-golden-pre-h2.json`) and re-asserted post-typing. A connection
/// refused before anything was sent is a FREE retry: `billed:false`,
/// `billing_risk:"request_not_sent"` (the `http500...billed_unknown` CAP-03
/// pin keeps the server-class rows billed — see tests.rs).
const RETRY_ROWS_GOLDEN: &str = r#"[{"n":4,"ts":"<ts>","kind":"retry","turn_id":"<turn_id>","class":"transport","retry":1,"delay_ms":50,"billed":false,"billing_risk":"request_not_sent","stage":"setup","reason":"provider transport error: error sending request"},{"n":7,"ts":"<ts>","kind":"retry","turn_id":"<turn_id>","class":"transport","retry":2,"delay_ms":100,"billed":false,"billing_risk":"request_not_sent","stage":"setup","reason":"provider transport error: error sending request"},{"n":10,"ts":"<ts>","kind":"retry","turn_id":"<turn_id>","class":"transport","retry":3,"delay_ms":200,"billed":false,"billing_risk":"request_not_sent","stage":"setup","reason":"provider transport error: error sending request"}]"#;

#[tokio::test]
async fn retry_rows_are_byte_identical_after_typing() {
    let provider = ScriptedProvider::start(vec![answer("unused")]).await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "retry-test").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "retry-test").unwrap()));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "retry-test").unwrap();
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    let result = run_turn(&mut engine).await;
    assert!(result.unwrap_err().to_string().contains("after 3 retries"));
    drop(provider);

    let events = Journal::open_existing(home.path(), "retry-test")
        .unwrap()
        .read_all()
        .unwrap();
    let retries = events
        .iter()
        .filter(|event| event.kind() == Some("retry"))
        .collect::<Vec<_>>();
    assert_eq!(retries.len(), 3, "the per-turn retry budget is untouched");
    for (index, retry) in retries.iter().enumerate() {
        assert_eq!(retry.get("class"), Some(&json!("transport")));
        assert_eq!(retry.get("stage"), Some(&json!("setup")));
        assert_eq!(retry.get("retry"), Some(&json!(index + 1)));
        // A connect refusal before the request was sent is a free retry
        // (CAP-03/decide_retry parity: billed stays false, risk is named).
        assert_eq!(retry.get("billed"), Some(&json!(false)));
        assert_eq!(retry.get("billing_risk"), Some(&json!("request_not_sent")));
    }
    // Byte-identity: canonicalize the volatile turn id and timestamp, then
    // compare the whole row list against the pre-H2 golden.
    let rows = retries
        .iter()
        .map(|event| {
            let mut row = event.to_value();
            row["turn_id"] = json!("<turn_id>");
            row["ts"] = json!("<ts>");
            row
        })
        .collect::<Vec<_>>();
    let canonical = serde_json::to_string(&rows).unwrap();
    let golden: Value = serde_json::from_str(RETRY_ROWS_GOLDEN).expect("golden parses");
    assert_eq!(
        serde_json::to_value(&rows).unwrap(),
        golden,
        "retry rows must stay byte-identical after typing"
    );
    assert!(!canonical.is_empty());
}

// ---- RED test 6: the thirteen trace contracts ------------------------------

struct TraceRun {
    id: &'static str,
    events: Vec<JournalEvent>,
}

async fn trace_clean_completion() -> TraceRun {
    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let mut harness = Harness::new(&provider);
    harness.run().await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    TraceRun {
        id: "clean_completion",
        events: harness.events(),
    }
}

async fn trace_tool_batch() -> TraceRun {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("a", "read", json!({"path": "a.txt"})),
                tool("b", "read", json!({"path": "b.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("both"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "a\n").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "b\n").unwrap();
    harness.run().await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 2);
    TraceRun {
        id: "tool_batch",
        events: harness.events(),
    }
}

async fn trace_provider_failure() -> TraceRun {
    let failing = "data: {\"error\":{\"message\":\"fixture failure\"}}\n\n".to_string();
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("call-1", "read", json!({"path": "a.txt"}))],
            "tool_calls",
            true,
        )),
        Response::sse(failing),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, _) = harness.run().await;
    assert!(result.unwrap_err().contains("fixture failure"));
    assert_eq!(provider.finish().await.len(), 2);
    TraceRun {
        id: "provider_failure",
        events: harness.events(),
    }
}

async fn trace_retry() -> TraceRun {
    let provider = ScriptedProvider::start(vec![answer("unused")]).await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "retry-test").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "retry-test").unwrap()));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "retry-test").unwrap();
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    let (result, _) = collect_chat(&mut engine).await;
    assert!(result.unwrap_err().contains("after 3 retries"));
    drop(provider);
    TraceRun {
        id: "retry",
        events: Journal::open_existing(home.path(), "retry-test")
            .unwrap()
            .read_all()
            .unwrap(),
    }
}

async fn trace_budget() -> TraceRun {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![tool("budget-call", "read", json!({"path": "missing.txt"}))],
        "tool_calls",
        true,
    ))])
    .await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "budget-test").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "budget-test").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "budget-test").unwrap();
    let mut engine = Engine::with_parts_and_budget(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        TurnBudget {
            max_steps: Some(1),
            max_requests: None,
            max_seconds: None,
        },
    );
    let (result, _) = collect_chat(&mut engine).await;
    result.expect("a budget stop is an ordinary Ok terminal");
    assert_eq!(provider.finish().await.len(), 1);
    TraceRun {
        id: "budget",
        events: Journal::open_existing(home.path(), "budget-test")
            .unwrap()
            .read_all()
            .unwrap(),
    }
}

async fn trace_interruption() -> TraceRun {
    let partial = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "partial"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    );
    let provider = ScriptedProvider::start(vec![
        Response::sse(partial).pause_after_events(1, Duration::from_millis(250))
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    let cancelled = cancellation.clone();
    let mut output = Vec::new();
    let run = timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| output.push(event)),
    );
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(cancelled.cancel());
    };
    let (result, ()) = tokio::join!(run, cancel);
    result
        .expect("engine turn deadline")
        .expect("a mid-stream hard cancel is an ordinary Ok terminal");
    let _ = provider.finish().await;
    TraceRun {
        id: "interruption",
        events: harness.events(),
    }
}

async fn trace_message_stop() -> TraceRun {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            tool("call-b2-a", "read", json!({"path": "a.txt"})),
            tool("call-b2-b", "read", json!({"path": "b.txt"})),
            tool("call-b2-c", "read", json!({"path": "c.txt"})),
        ],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "beta").unwrap();
    std::fs::write(harness.workspace.path().join("c.txt"), "gamma").unwrap();
    let cancellation = TurnCancellation::default();
    let stop = cancellation.clone();
    let first_fired = Arc::new(Mutex::new(Vec::new()));
    let fired_sink = first_fired.clone();
    let mut output = Vec::new();
    timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| {
                if let EngineEvent::ToolResult(_) = &event {
                    let mut fired = fired_sink.lock().unwrap();
                    if fired.is_empty() {
                        stop.request_message();
                    }
                    fired.push(());
                }
                output.push(event);
            }),
    )
    .await
    .expect("engine turn deadline")
    .unwrap();
    assert!(!first_fired.lock().unwrap().is_empty());
    assert_eq!(provider.finish().await.len(), 1);
    TraceRun {
        id: "message_stop",
        events: harness.events(),
    }
}

/// Fires a hard cancel from `prewarm_read_batch` — right after the tool batch
/// is durable and before call 0 dispatches.
struct CancelAfterDurableBatch {
    inner: RuntimeToolHost,
    cancellation: TurnCancellation,
}

impl ToolHost for CancelAfterDurableBatch {
    fn owns_receipts(&self) -> bool {
        self.inner.owns_receipts()
    }

    fn may_execute(&self) -> bool {
        self.inner.may_execute()
    }

    fn prewarm_read_batch(&self, calls: &[crate::provider::ToolCall]) {
        self.cancellation.request_now();
        self.inner.prewarm_read_batch(calls);
    }

    fn record_not_executed(
        &self,
        call: &crate::provider::ToolCall,
        reason: &str,
    ) -> std::io::Result<crate::tools::ToolResult> {
        self.inner.record_not_executed(call, reason)
    }

    fn execute<'a>(
        &'a self,
        call: &'a crate::provider::ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        self.inner.execute(call)
    }

    fn execute_cancellable<'a>(
        &'a self,
        call: &'a crate::provider::ToolCall,
        cancellation: &'a TurnCancellation,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        self.inner.execute_cancellable(call, cancellation)
    }
}

async fn trace_cancel_after_batch() -> TraceRun {
    let provider = ScriptedProvider::start(vec![Response::sse(text_tool_stream(
        "Looking now.",
        vec![tool("call-b1-a", "read", json!({"path": "a.txt"}))],
    ))])
    .await;
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "alpha").unwrap();
    let journal = Journal::new(home.path(), "engine-test").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "engine-test").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "engine-test")
        .unwrap()
        .with_approval_timeout(DEADLINE);
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(CancelAfterDurableBatch {
            inner: host,
            cancellation: trigger,
        }),
        "test-model",
    );
    let mut output = Vec::new();
    timeout(
        DEADLINE,
        engine.chat_events_cancellable("inspect", &cancellation, |event| output.push(event)),
    )
    .await
    .expect("engine turn deadline")
    .unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    TraceRun {
        id: "cancel_after_batch",
        events: Journal::open_existing(home.path(), "engine-test")
            .unwrap()
            .read_all()
            .unwrap(),
    }
}

async fn trace_seam_c_cancel() -> TraceRun {
    let provider = ScriptedProvider::start(vec![
        answer("first").pause_after_events(1, Duration::from_millis(250)),
        answer("never requested"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let steering = harness.engine.steering_queue();
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    harness.engine.set_seam_hook(move |seam, claimed| {
        if seam == "C" && claimed.is_none() {
            trigger.request_now();
        }
    });
    let mut output = Vec::new();
    let run = timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| output.push(event)),
    );
    let enqueue = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        steering.enqueue(steer_item("q-c")).unwrap();
    };
    let (result, ()) = tokio::join!(run, enqueue);
    result
        .expect("engine turn deadline")
        .expect("a seam-C hard cancel is an ordinary Ok terminal");
    drop(provider);
    TraceRun {
        id: "seam_c_cancel",
        events: harness.events(),
    }
}

async fn trace_approval_denied() -> TraceRun {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool(
                "edit-1",
                "edit",
                json!({"path": "a.txt", "old_str": "old\n", "new_str": "new\n"}),
            )],
            "tool_calls",
            true,
        )),
        answer("Edit refused; file unchanged."),
    ])
    .await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "old\n").unwrap();
    let journal = Journal::new(home.path(), "engine-test").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "engine-test").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "engine-test")
        .unwrap()
        .with_approval_timeout(DEADLINE);
    let approvals = host.approvals();
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    let deny = {
        let approvals = approvals.clone();
        async move {
            let mut requests = approvals.subscribe();
            let request = timeout(DEADLINE, requests.recv())
                .await
                .expect("approval request deadline")
                .unwrap();
            assert!(approvals
                .respond(&request.approval_id, ApprovalDecision::Deny)
                .unwrap());
        }
    };
    let deny = tokio::spawn(deny);
    let (result, _) = collect_chat(&mut engine).await;
    result.expect("a denied edit continues the turn truthfully");
    deny.await.expect("approval task completed");
    assert_eq!(provider.finish().await.len(), 2);
    TraceRun {
        id: "approval_denied",
        events: Journal::open_existing(home.path(), "engine-test")
            .unwrap()
            .read_all()
            .unwrap(),
    }
}

async fn trace_steering() -> TraceRun {
    let provider = ScriptedProvider::start(vec![answer("done")]).await;
    let mut harness = Harness::new(&provider);
    harness
        .engine
        .steering_queue()
        .enqueue(steer_item("q-steer"))
        .unwrap();
    harness.run().await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    TraceRun {
        id: "steering",
        events: harness.events(),
    }
}

async fn trace_sibling_abort() -> TraceRun {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("failed", "read", json!({"path": "missing.txt"})),
                tool(
                    "must-not-edit",
                    "edit",
                    json!({"path": "a.txt", "old_str": "old", "new_str": "new"}),
                ),
                tool("must-not-read", "read", json!({"path": "a.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("Replan after the failed read."),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "old").unwrap();
    harness.run().await.0.unwrap();
    provider.finish().await;
    TraceRun {
        id: "sibling_abort",
        events: harness.events(),
    }
}

/// Journal-only fixture: the recovery fixture emits these rows directly; no
/// engine turn runs.
async fn trace_resume_facts() -> TraceRun {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "phase-facts").unwrap();
    journal
        .emit("turn_start", json!({"model": "m", "turn_id": "t"}))
        .unwrap();
    journal
        .emit(
            "provider_request",
            json!({"request_id": "r", "turn_id": "t", "model": "m"}),
        )
        .unwrap();
    TraceRun {
        id: "resume_facts",
        events: journal.read_all().unwrap(),
    }
}

async fn run_all_traces() -> Vec<TraceRun> {
    let mut runs = Vec::with_capacity(13);
    runs.push(trace_clean_completion().await);
    runs.push(trace_tool_batch().await);
    runs.push(trace_provider_failure().await);
    runs.push(trace_retry().await);
    runs.push(trace_budget().await);
    runs.push(trace_interruption().await);
    runs.push(trace_message_stop().await);
    runs.push(trace_cancel_after_batch().await);
    runs.push(trace_seam_c_cancel().await);
    runs.push(trace_approval_denied().await);
    runs.push(trace_steering().await);
    runs.push(trace_sibling_abort().await);
    runs.push(trace_resume_facts().await);
    runs
}

#[tokio::test]
async fn thirteen_trace_contracts_stay_byte_identical() {
    let manifest: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/engine/differential_cases.json"
    ))
    .unwrap();
    let cases = manifest["cases"].as_array().unwrap();
    let runs = run_all_traces().await;
    assert_eq!(runs.len(), cases.len(), "all 13 contracts are driven");
    for run in &runs {
        let case = cases
            .iter()
            .find(|case| case["id"] == run.id)
            .unwrap_or_else(|| panic!("fixture run without a contract: {}", run.id));
        assert_eq!(case["id"], json!(run.id));
        // Kinds, dense n, exactly-one terminal, terminal reason: unchanged.
        crate::trace_contract::assert_case(run.id, &run.events);
        // H2's additive contract on the error terminal: the classification is
        // present, inside the closed set, and truthful per trace.
        if let Some(error_row) = run
            .events
            .iter()
            .find(|event| event.kind() == Some("error"))
        {
            let classification = error_row
                .get("classification")
                .and_then(Value::as_str)
                .unwrap_or_else(|| {
                    panic!(
                        "{}: error terminal must gain the additive classification",
                        run.id
                    )
                });
            assert!(
                CLOSED_CLASSIFICATIONS.contains(&classification),
                "{}: classification {classification} outside the closed set",
                run.id
            );
            let expected = match run.id {
                "provider_failure" => "server",
                "retry" => "transport",
                other => panic!("unexpected error terminal in trace {other}"),
            };
            assert_eq!(classification, expected, "{} error-terminal class", run.id);
        }
        assert_eq!(kinds_of(&run.events).len(), run.events.len());
    }
}

// ---- RED test 7: cancel paths keep Ok(()) ----------------------------------

#[tokio::test]
async fn cancel_paths_still_return_ok_with_identical_rows() {
    // The internal marker exists and stays an internal marker: never returned
    // by an entry API, classified `cancelled` at the `terminal` stage.
    assert_eq!(
        EngineError::TurnCancelled.as_case(),
        ErrorCase::TurnCancelled
    );
    assert!(EngineError::TurnCancelled.is_cancel());
    assert_eq!(EngineError::TurnCancelled.stage().as_str(), "terminal");
    assert_eq!(
        EngineError::TurnCancelled.classification().as_str(),
        "cancelled"
    );
    assert!(!EngineError::TurnFailed {
        reason: "engine continuation did not complete".into(),
    }
    .is_cancel());

    // Hard cancel mid-stream.
    let body = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "partial"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    );
    let provider = ScriptedProvider::start(vec![
        Response::sse(body).pause_after_events(1, Duration::from_millis(250))
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    let cancelled = cancellation.clone();
    let mut output = Vec::new();
    let run = timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| output.push(event)),
    );
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(cancelled.cancel());
    };
    let (result, ()) = tokio::join!(run, cancel);
    let outcome = result.expect("engine turn deadline");
    assert!(
        outcome.is_ok(),
        "cancel must keep Ok(()) semantics (B4 parity)"
    );
    let _ = provider.finish().await;
    let events = harness.events();
    crate::trace_contract::assert_case("interruption", &events);
    let turn_end = events
        .iter()
        .find(|event| event.kind() == Some("turn_end"))
        .expect("turn_end");
    assert_eq!(turn_end.get("reason"), Some(&json!("interrupted")));
    assert_eq!(turn_end.get("status"), Some(&json!("cancelled")));
    let assistant = events
        .iter()
        .find(|event| event.kind() == Some("assistant"))
        .expect("terminal assistant");
    assert_eq!(assistant.get("text"), Some(&json!("partial")));
    assert_eq!(assistant.get("interrupted"), Some(&json!(true)));
    assert_eq!(assistant.get("partial"), Some(&json!(true)));
    assert_eq!(
        output
            .iter()
            .filter(|event| matches!(event, EngineEvent::TurnEnded { .. }))
            .count(),
        1
    );
    assert!(
        !output
            .iter()
            .any(|event| matches!(event, EngineEvent::Error { .. })),
        "a cancel terminal emits no error event"
    );
    assert!(matches!(
        output.last(),
        Some(EngineEvent::Phase(PhaseObservation {
            phase: TurnPhase::Failed,
            ..
        }))
    ));

    // Message-stop flavor: also an ordinary Ok terminal.
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            tool("call-b2-a", "read", json!({"path": "a.txt"})),
            tool("call-b2-b", "read", json!({"path": "b.txt"})),
        ],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "beta").unwrap();
    let cancellation = TurnCancellation::default();
    let stop = cancellation.clone();
    let fired = Arc::new(Mutex::new(false));
    let fired_sink = fired.clone();
    let outcome = timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| {
                if let EngineEvent::ToolResult(_) = &event {
                    let mut fired = fired_sink.lock().unwrap();
                    if !*fired {
                        stop.request_message();
                        *fired = true;
                    }
                }
            }),
    )
    .await
    .expect("engine turn deadline");
    assert!(
        outcome.is_ok(),
        "a message-stop cancel is an ordinary Ok terminal"
    );
    assert!(*fired.lock().unwrap());
    let _ = provider.finish().await;
}

// ---- RED test 8: additive-only for kernel-shaped readers -------------------

#[derive(serde::Deserialize)]
struct PreH2ErrorRow {
    stage: String,
    text: String,
    turn_id: String,
}

#[derive(serde::Deserialize)]
struct PreH2CorpusRow {
    id: String,
}

#[test]
fn additive_fields_are_unknown_field_tolerant_in_python_shaped_readers() {
    // A pre-H2 kernel-shaped reader (the old error-row shape) must keep
    // parsing the new row: the added fields are additive-only.
    let row = json!({
        "classification": "unknown",
        "stage": "completion",
        "text": "provider stream ended without a finish event",
        "turn_id": "turn_1",
    });
    let old: PreH2ErrorRow =
        serde_json::from_value(row).expect("old-shape read tolerates new fields");
    assert_eq!(old.stage, "completion");
    assert_eq!(old.text, "provider stream ended without a finish event");
    assert_eq!(old.turn_id, "turn_1");

    // The corpus rows must carry exactly the canonical key set (no silent
    // drift), and a kernel-shaped reader that knows only `id` must keep
    // reading them.
    let corpus: Value = serde_json::from_str(CORPUS).expect("corpus parses");
    let expected_keys = BTreeSet::from([
        "id".to_string(),
        "input".to_string(),
        "python_class".to_string(),
        "rust_class".to_string(),
        "rust_stage".to_string(),
        "typed".to_string(),
    ]);
    for row in corpus["cases"].as_array().expect("cases array") {
        let keys = row
            .as_object()
            .expect("row object")
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        assert_eq!(
            keys, expected_keys,
            "corpus row {} must carry exactly the canonical schema",
            row["id"]
        );
        let old: PreH2CorpusRow = serde_json::from_value(row.clone())
            .expect("old-shape read tolerates the added corpus columns");
        assert!(!old.id.is_empty());
    }
}

#[tokio::test]
async fn parent_identity_repair_requires_intervening_success_and_has_a_turn_limit() {
    for (success, collisions, recovered) in [(true, 2, true), (false, 2, false), (true, 4, false)] {
        let mut script = Vec::new();
        for i in 0..collisions {
            let path = if i == 0 || success {
                format!("{i}.txt")
            } else {
                "missing.txt".into()
            };
            script.push(Response::sse(tool_stream(
                vec![tool(&format!("id{i}"), "read", json!({"path":path}))],
                "tool_calls",
                true,
            )));
            script.push(Response::sse(tool_stream(
                vec![
                    tool(
                        &format!("unused{i}"),
                        "write",
                        json!({"path":"discarded.txt","content":"bad"}),
                    ),
                    tool("id0", "read", json!({"path":"discarded.txt"})),
                ],
                "tool_calls",
                true,
            )));
        }
        if recovered {
            script.push(answer("Done."));
        }
        let provider = ScriptedProvider::start(script).await;
        let mut harness = Harness::new(&provider);
        harness.engine = harness.engine.with_step_cap(12);
        for i in 0..collisions {
            std::fs::write(
                harness.workspace.path().join(format!("{i}.txt")),
                format!("receipt-{i}"),
            )
            .unwrap();
        }
        let result = run_turn(&mut harness.engine).await;
        if recovered {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().as_case(), ErrorCase::ToolCallIdentity);
        }
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 2 * collisions + usize::from(recovered));
        if recovered {
            let context = requests.last().unwrap()["messages"].to_string();
            assert!(context.contains("receipt-0") && context.contains("receipt-1"));
            assert!(!context.contains("discarded.txt"));
        }
        let events = harness.events();
        let count = |kind| events.iter().filter(|e| e.kind() == Some(kind)).count();
        assert_eq!(count("note"), collisions - usize::from(!recovered));
        assert_eq!(count("action"), collisions);
        assert_eq!(count("tool_result"), collisions);
        assert!(!harness.workspace.path().join("discarded.txt").exists());
    }
}

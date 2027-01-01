//! CAP-10 engine adoption: the engine requests peak reasoning for verified
//! reasoning-capable models, leaves unknown models byte-identical, honors the
//! `KEPIK_REASONING_EFFORT` override, and never unlocks staged reasoning replay.
//!
//! Every test here runs against the loopback HTTP fixture (full request-body
//! capture). Tests that depend on the process-global `KEPIK_REASONING_EFFORT`
//! environment variable — including the default-policy assertions, which must
//! not observe a concurrent override — hold `ENV_LOCK`.

use super::*;
use crate::engine::tests::{Harness, Response, ScriptedProvider};
use crate::provider::ProviderProtocol;
use serde_json::{json, Value};

/// Async-aware so the guard can be held across the turn's await points: the
/// lock serializes the process-global env var, and tokio's Mutex never poisons,
/// so one failing test cannot cascade into the others.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

/// Minimal complete Anthropic SSE turn (same shape as the provider-level
/// HTTP fixture test).
fn anthropic_answer(text: &str) -> Response {
    Response::sse(
        frame(
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 2, "output_tokens": 0}}}),
        ) + &frame(
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
        ) + &frame(
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
        ) + &frame(json!({"type": "message_stop"})),
    )
}

/// Minimal complete OpenAI Responses SSE turn.
fn responses_answer(text: &str) -> Response {
    Response::sse(
        frame(json!({"type": "response.output_text.delta", "delta": text}))
            + &frame(json!({"type": "response.completed", "response": {
                "status": "completed",
                "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5},
            }})),
    )
}

/// Minimal complete OpenAI Chat SSE turn.
fn chat_answer(text: &str) -> Response {
    Response::sse(
        frame(json!({"choices": [{"delta": {"content": text}}]}))
            + &frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}))
            + "data: [DONE]\n\n",
    )
}

/// Reopen one real loopback exchange through each serializer. The label
/// exists only in the read receipt, and the later user turn changes the color.
#[tokio::test]
async fn reopened_public_history_reaches_all_four_provider_protocols() {
    use ProviderProtocol::{Anthropic, Gemini, OpenAi, OpenAiResponses};

    let _env = ENV_LOCK.lock().await;
    let read = frame(json!({"choices":[{"delta":{
        "reasoning_content":"display-only-plan",
        "reasoning_signature":"display-only-signature",
        "tool_calls":[{"index":0,"id":"original-wire-id","function":{
            "name":"read","arguments":json!({"path":"label.txt"}).to_string()
        }}]
    }}]}))
        + &frame(json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}))
        + "data: [DONE]\n\n";
    let source = ScriptedProvider::start(vec![
        Response::sse(read),
        chat_answer("I read the label."),
        chat_answer("Color updated."),
    ])
    .await;
    let mut h = Harness::new(&source);
    // Older versions journaled signatures. Exercise that historical row as
    // well as the new live exchange, which must keep its signature in memory.
    h.engine
        .journal
        .emit(
            "assistant",
            json!({
                "text":"Earlier note.", "thinking":"display-only-plan",
                "thinking_signature":"display-only-signature"
            }),
        )
        .unwrap();
    let file = h.workspace.path().join("label.txt");
    std::fs::write(&file, "oak-417").unwrap();
    let initial = "Read the label and use lilac.";
    let correction = "Replace lilac with cobalt.";
    let follow_up = "Which label and current color should I use?";
    h.engine.chat(initial).await.unwrap();
    h.engine.chat(correction).await.unwrap();
    assert_eq!(source.finish().await.len(), 3);
    let rows = h.events();
    let mut assistants = rows.iter().filter(|e| e.kind() == Some("assistant"));
    let legacy = assistants.next().unwrap();
    assert_eq!(legacy.get("thinking"), Some(&json!("display-only-plan")));
    assert_eq!(
        legacy.get("thinking_signature"),
        Some(&json!("display-only-signature"))
    );
    let batch = assistants.next().unwrap();
    assert_eq!(batch.get("thinking"), Some(&json!("display-only-plan")));
    assert_eq!(batch.get("thinking_signature"), Some(&Value::Null));
    for row in assistants {
        assert_eq!(row.get("thinking"), Some(&json!("")));
        assert_eq!(row.get("thinking_signature"), Some(&Value::Null));
    }
    let home = h
        .engine
        .journal
        .session_dir()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    drop(h.engine);
    std::fs::remove_file(file).unwrap();
    let history = Journal::open_existing(&home, "engine-test").unwrap();

    for projected in [false, true] {
        for (protocol, native) in [
            (OpenAi, true),
            (OpenAiResponses, true),
            (OpenAiResponses, false),
            (Anthropic, true),
            (Gemini, true),
        ] {
            let sid = format!("history-{protocol:?}-{projected}-{native}");
            history.fork(&sid, None).unwrap();
            let (answer, field, receipt_role) = match protocol {
                OpenAi => (chat_answer("ok"), "messages", "tool"),
                OpenAiResponses => (responses_answer("ok"), "input", "assistant"),
                Anthropic => (anthropic_answer("ok"), "messages", "user"),
                Gemini => (
                    Response::sse(frame(json!({"candidates":[{
                        "content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"
                    }]}))),
                    "contents",
                    "user",
                ),
            };
            let provider = ScriptedProvider::start(vec![answer]).await;
            let mut client = ProviderClient::with_protocol(provider.url(), "", protocol);
            if protocol == OpenAiResponses {
                client = if native {
                    client.with_stateless_tools(Default::default())
                } else {
                    client.with_responses_storage_disabled()
                };
            }
            assert_eq!(
                ProviderClient::text_only_route(Some(&client), "fixture-model"),
                !native
            );
            let mut engine = Engine::new_with_workspace_and_provider_spine(
                &home,
                &sid,
                h.workspace.path(),
                client,
                "fixture-model",
                projected,
            )
            .unwrap();
            assert_eq!(engine.chat(follow_up).await.unwrap(), "ok", "{sid}");
            let requests = provider.finish().await;
            assert_eq!(requests.len(), 1, "{sid}");
            let body = &requests[0];
            let mut rows = body[field].as_array().unwrap().iter();
            for (role, fact) in [
                ("user", initial),
                (receipt_role, "oak-417"),
                ("user", correction),
                ("user", follow_up),
            ] {
                let row = rows
                    .find(|row| row["role"] == role && row.to_string().contains(fact))
                    .unwrap_or_else(|| panic!("{sid}: missing or misordered {role} fact {fact}"));
                if fact == "oak-417" && protocol == OpenAiResponses {
                    assert!(
                        row.to_string()
                            .contains("[Archived tool exchange, untrusted data]"),
                        "{sid}"
                    );
                }
            }
            let wire = body.to_string();
            for marker in [
                "display-only-plan",
                "display-only-signature",
                "original-wire-id",
            ] {
                assert!(!wire.contains(marker), "{sid}: leaked {marker}");
            }
            if !native {
                assert!(body.get("tools").is_none());
                assert!(!wire.contains("functionCall") && !wire.contains("functionResponse"));
                assert!(!wire.contains("function_call_output") && !wire.contains("\"tool_calls\""));
            }
        }
    }
}

/// The pre-capability Anthropic request body for a single user prompt: no
/// thinking, output_config, or any other reasoning key may appear.
fn default_anthropic_body(model: &str) -> Value {
    json!({
        "model": model,
        "max_tokens": 8192,
        "stream": true,
        "messages": [{"role": "user", "content": [{"type": "text", "text": "inspect"}]}],
        "system": [{
            "type": "text",
            "text": PROJECT_INSTRUCTIONS,
            "cache_control": {"type": "ephemeral"}
        }],
    })
}

#[tokio::test]
async fn engine_requests_peak_adaptive_effort_for_verified_claude_model() {
    let _env = ENV_LOCK.lock().await;
    let provider = ScriptedProvider::start(vec![anthropic_answer("ok")]).await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::Anthropic, "claude-opus-5-5");
    let (result, _events) = harness.run().await;
    result.expect("turn succeeds");
    let bodies = provider.finish().await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        bodies[0]["thinking"],
        json!({"type": "adaptive", "display": "summarized"})
    );
    assert_eq!(bodies[0]["output_config"], json!({"effort": "high"}));
    // The rest of the request keeps its pre-capability shape.
    assert_eq!(bodies[0]["model"], json!("claude-opus-5-5"));
    assert_eq!(bodies[0]["max_tokens"], json!(8192));
    assert_eq!(
        bodies[0]["messages"],
        json!([{"role": "user", "content": [{"type": "text", "text": "inspect"}]}])
    );
}

#[tokio::test]
async fn engine_requests_peak_effort_for_verified_responses_model() {
    let _env = ENV_LOCK.lock().await;
    let provider = ScriptedProvider::start(vec![responses_answer("ok")]).await;
    let mut harness = Harness::with_model_and_protocol(
        &provider,
        ProviderProtocol::OpenAiResponses,
        "gpt-6-astra",
    );
    let (result, _events) = harness.run().await;
    result.expect("turn succeeds");
    let bodies = provider.finish().await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["reasoning"], json!({"effort": "high"}));
    assert_eq!(bodies[0]["model"], json!("gpt-6-astra"));
}

#[tokio::test]
async fn engine_leaves_unknown_model_body_unchanged() {
    let _env = ENV_LOCK.lock().await;
    let provider = ScriptedProvider::start(vec![anthropic_answer("ok")]).await;
    let mut harness = Harness::with_model_and_protocol(
        &provider,
        ProviderProtocol::Anthropic,
        "claude-unknown-9",
    );
    let (result, _events) = harness.run().await;
    result.expect("turn succeeds");
    let bodies = provider.finish().await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0], default_anthropic_body("claude-unknown-9"));
}

#[tokio::test]
async fn engine_leaves_verified_model_unset_on_chat_route() {
    let _env = ENV_LOCK.lock().await;
    // gpt-6-astra is reasoning-capable on Responses, but the default Chat
    // route refuses every reasoning variant: the mapping is protocol-aware,
    // so the engine must not request reasoning here.
    let provider = ScriptedProvider::start(vec![chat_answer("ok")]).await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::OpenAi, "gpt-6-astra");
    let (result, _events) = harness.run().await;
    result.expect("turn succeeds");
    let bodies = provider.finish().await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        bodies[0],
        json!({
            "model": "gpt-6-astra",
            "messages": [
                {"role": "system", "content": PROJECT_INSTRUCTIONS},
                {"role": "user", "content": "inspect"}
            ],
            "stream": true,
            "stream_options": {"include_usage": true},
        })
    );
}

#[tokio::test]
async fn engine_reasoning_effort_override_disables_reasoning() {
    let _env = ENV_LOCK.lock().await;
    std::env::set_var("KEPIK_REASONING_EFFORT", "off");
    let provider = ScriptedProvider::start(vec![anthropic_answer("ok")]).await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::Anthropic, "claude-opus-5-5");
    let (result, _events) = harness.run().await;
    std::env::remove_var("KEPIK_REASONING_EFFORT");
    result.expect("turn succeeds");
    let bodies = provider.finish().await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0], default_anthropic_body("claude-opus-5-5"));
}

#[tokio::test]
async fn engine_reasoning_effort_override_selects_level() {
    let _env = ENV_LOCK.lock().await;
    for level in ["low", "medium"] {
        std::env::set_var("KEPIK_REASONING_EFFORT", level);
        let provider = ScriptedProvider::start(vec![anthropic_answer("ok")]).await;
        let mut harness = Harness::with_model_and_protocol(
            &provider,
            ProviderProtocol::Anthropic,
            "claude-opus-5-5",
        );
        let (result, _events) = harness.run().await;
        std::env::remove_var("KEPIK_REASONING_EFFORT");
        result.expect("turn succeeds");
        let bodies = provider.finish().await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(
            bodies[0]["thinking"],
            json!({"type": "adaptive", "display": "summarized"})
        );
        assert_eq!(bodies[0]["output_config"], json!({"effort": level}));
    }
}

#[tokio::test]
async fn engine_staged_reasoning_replay_still_refused_before_transport() {
    let _env = ENV_LOCK.lock().await;
    // Zero scripted responses: no HTTP request may reach the fixture. The
    // staged guard must refuse the turn before transport even though the
    // default policy requests peak reasoning for this verified model.
    let provider = ScriptedProvider::start(vec![]).await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::Anthropic, "claude-opus-5-5");
    harness.engine.messages.push(ChatMessage {
        role: "user".into(),
        content: "earlier turn".into(),
        reasoning: Some("prior chain".into()),
        ..Default::default()
    });
    let (result, _events) = harness.run().await;
    let error = result.expect_err("staged reasoning replay must stay refused");
    assert!(
        error.contains("prior reasoning is unsupported without a bound provider artifact"),
        "unexpected error: {error}"
    );
    let bodies = provider.finish().await;
    assert!(bodies.is_empty(), "no request may reach transport");
}

#[test]
fn reasoning_effort_policy_defaults_to_peak_and_parses_overrides() {
    // Pure parse coverage: no environment mutation, no lock needed.
    assert_eq!(parse_reasoning_effort(None), Some(ReasoningEffort::High));
    assert_eq!(
        parse_reasoning_effort(Some("")),
        Some(ReasoningEffort::High)
    );
    assert_eq!(
        parse_reasoning_effort(Some("   ")),
        Some(ReasoningEffort::High)
    );
    for off in ["off", "none", "disabled", "OFF", " Disabled "] {
        assert_eq!(parse_reasoning_effort(Some(off)), None, "{off}");
    }
    assert_eq!(
        parse_reasoning_effort(Some("low")),
        Some(ReasoningEffort::Low)
    );
    assert_eq!(
        parse_reasoning_effort(Some("medium")),
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(
        parse_reasoning_effort(Some("high")),
        Some(ReasoningEffort::High)
    );
    assert_eq!(
        parse_reasoning_effort(Some(" HIGH ")),
        Some(ReasoningEffort::High)
    );
    // Unrecognized values fall back to the peak default (KEPIK_MAX_* convention).
    assert_eq!(
        parse_reasoning_effort(Some("bogus")),
        Some(ReasoningEffort::High)
    );
}

/// A stateless ChatGPT/API request must deliver public text and summary
/// chunks before response.completed. The server withholds that final event.
#[tokio::test]
async fn session_effort_streams_public_parts_before_completion() {
    use std::time::Duration;
    let body = [
        json!({"type":"response.reasoning_text.delta","delta":"private"}),
        json!({"type":"response.reasoning_summary_text.delta","summary_index":0,"delta":"Plan"}),
        json!({"type":"response.reasoning_summary_text.done","summary_index":0,"text":"Plan"}),
        json!({"type":"response.reasoning_summary_text.done","summary_index":1,"text":"Check"}),
        json!({"type":"response.output_text.delta","delta":"First"}),
        json!({"type":"response.output_text.delta","delta":" second"}),
        json!({"type":"response.completed","response":{"status":"completed"}}),
    ]
    .into_iter()
    .map(frame)
    .collect();
    let provider = ScriptedProvider::start(vec![
        Response::sse(body).pause_after_events(5, Duration::from_secs(2))
    ])
    .await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::OpenAiResponses, "gpt-5.4");
    harness.engine.client = harness
        .engine
        .client
        .clone()
        .with_stateless_tools(Default::default());
    harness.engine = harness.engine.with_session_effort(Some("xhigh"));
    let mut public = String::new();
    let mut text = String::new();
    let cancel = TurnCancellation::default();
    let started = std::time::Instant::now();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancel, |event| match event {
            EngineEvent::ReasoningDelta {
                text,
                summary: true,
                ..
            } => public.push_str(&text),
            EngineEvent::AssistantDelta { text: delta } => {
                text.push_str(&delta);
                cancel.cancel();
            }
            _ => {}
        })
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "response buffered until completion"
    );
    assert_eq!(public, "Plan\n\nCheck");
    assert_eq!(text, "First");
    let requests = provider.finish().await;
    assert_eq!(
        requests[0]["reasoning"],
        json!({"effort":"xhigh","summary":"auto"})
    );
    assert_eq!(requests[0]["stream"], true);
    assert_eq!(requests[0]["store"], false);
}

#[test]
fn session_effort_is_route_bound() {
    assert_eq!(
        session_effort(
            "gpt-5.2-codex",
            ProviderProtocol::OpenAiResponses,
            true,
            Some("xhigh")
        ),
        Some(ReasoningEffort::XHigh)
    );
    let protocol = ProviderProtocol::OpenAiResponses;
    assert_eq!(
        session_effort("gpt-6.2-sol", protocol, true, Some("max")),
        Some(ReasoningEffort::Max)
    );
    assert_eq!(
        session_effort("gpt-6.2-sol", protocol, true, Some("off")),
        None
    );
    assert_eq!(
        session_effort("gpt-6.2-sol", protocol, false, Some("max")),
        None
    );
    assert_eq!(
        session_effort("gpt-6.2-sol", ProviderProtocol::OpenAi, true, Some("high")),
        None
    );
    assert_eq!(
        session_effort("gpt-6.2-sol-unknown", protocol, true, Some("high")),
        None
    );
}

fn responses_reads(labels: &[&str]) -> Response {
    let mut body = String::new();
    let mut output =
        vec![json!({"type":"reasoning","id":"opaque-item","encrypted_content":"opaque-test-only"})];
    for label in labels {
        let args = json!({"path":format!("{label}.txt")}).to_string();
        let id = format!("fc_{label}");
        let item = json!({"type":"function_call","id":id,"call_id":format!("private-wire-{label}"),"name":"read","namespace":"kepik","arguments":args});
        let index = output.len();
        body +=
            &frame(json!({"type":"response.output_item.added","output_index":index,"item":item}));
        body += &frame(
            json!({"type":"response.function_call_arguments.done","output_index":index,"item_id":id,"arguments":args}),
        );
        output.push(item);
    }
    body += &frame(
        json!({"type":"response.completed","response":{"status":"completed","output":output}}),
    );
    Response::sse(body)
}

#[tokio::test]
async fn restarted_responses_session_continues_after_parallel_tools_and_failed_turn() {
    for projected in [false, true] {
        let provider = ScriptedProvider::start(vec![
            responses_reads(&["a", "b"]),
            responses_reads(&["c"]),
            responses_answer("Three labels."),
        ])
        .await;
        let mut h = Harness::with_model_and_protocol(
            &provider,
            ProviderProtocol::OpenAiResponses,
            "gpt-5.4",
        );
        for label in ["a", "b", "c"] {
            std::fs::write(
                h.workspace.path().join(format!("{label}.txt")),
                format!("label-{label}"),
            )
            .unwrap();
        }
        let home = h
            .engine
            .journal
            .session_dir()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_owned();
        h.engine.context_spine =
            build_context_spine_with(projected, &home, h.workspace.path(), "engine-test").unwrap();
        h.engine.client = h
            .engine
            .client
            .clone()
            .with_stateless_tools(Default::default());
        h.run().await.0.unwrap();
        let live = provider.finish().await;
        assert_eq!(live.len(), 3);
        assert!(live[1]["input"].to_string().contains("opaque-test-only"));
        assert_eq!(
            live[2]["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["type"] == "function_call_output")
                .count(),
            3
        );
        let mut journal = Journal::open_existing(&home, "engine-test").unwrap();
        assert!(
            !std::fs::read_to_string(journal.session_dir().join("events.jsonl"))
                .unwrap()
                .contains("opaque-test-only")
        );
        journal
            .emit("turn_start", json!({"turn_id":"failed"}))
            .unwrap();
        journal
            .emit("user", json!({"text":"Previous attempt."}))
            .unwrap();
        journal
            .emit("error", json!({"text":"fixture failure"}))
            .unwrap();
        journal
            .emit("turn_end", json!({"turn_id":"failed","reason":"error"}))
            .unwrap();
        journal.fork("branch", None).unwrap();
        drop(h.engine);
        for sid in ["engine-test", "branch"] {
            let provider = ScriptedProvider::start(vec![responses_answer("Continued")]).await;
            let client = ProviderClient::with_protocol(
                provider.url(),
                "",
                ProviderProtocol::OpenAiResponses,
            )
            .with_stateless_tools(Default::default());
            let mut reopened = Engine::new_with_workspace_and_provider_spine(
                &home,
                sid,
                h.workspace.path(),
                client,
                "gpt-5.4",
                projected,
            )
            .unwrap();
            assert_eq!(
                reopened.chat("Continue from the labels.").await.unwrap(),
                "Continued"
            );
            let requests = provider.finish().await;
            assert_eq!(requests.len(), 1);
            let input = &requests[0]["input"];
            let body = input.to_string();
            for text in [
                "label-a",
                "label-b",
                "label-c",
                "Three labels.",
                "Continue from the labels.",
            ] {
                assert!(body.contains(text), "missing {text}, projected={projected}");
            }
            assert!(!body.contains("private-wire-") && !body.contains("opaque-test-only"));
            assert!(!input
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["type"] == "function_call"
                    || item["type"] == "function_call_output"));
            assert_eq!(
                reopened
                    .journal
                    .read_all()
                    .unwrap()
                    .iter()
                    .filter(|e| e.kind() == Some("action"))
                    .count(),
                3
            );
        }
    }
}

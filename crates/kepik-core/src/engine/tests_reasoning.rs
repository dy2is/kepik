//! The model gets its own reasoning back between the steps of one turn, on
//! every Chat and Anthropic service, and people see it as it arrives.
use super::tests::{answer, Harness, Response, ScriptedProvider};
use super::*;
use crate::provider::chat_reasoning::{
    ReasoningControl, ReasoningField, ReasoningLevel, ReasoningOrigin,
};
use crate::provider::{LearnedReasoning, ProviderProtocol};
use serde_json::{json, Value};

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

/// One reply that thinks, then reads the file.
fn step(id: &str, deltas: &[Value]) -> Response {
    let mut body = String::new();
    for delta in deltas {
        body += &frame(json!({"choices":[{"delta":delta}]}));
    }
    body += &frame(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,
        "function":{"name":"read","arguments":"{\"path\":\"note.txt\"}"}}]}}]}),
    );
    body += &frame(json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}));
    Response::sse(body + "data: [DONE]\n\n")
}

fn harness(provider: &ScriptedProvider) -> Harness {
    let h = Harness::new(provider);
    std::fs::write(h.workspace.path().join("note.txt"), "oak").unwrap();
    h
}

fn replies(request: &Value) -> Vec<&Value> {
    let messages = request["messages"].as_array().unwrap();
    messages
        .iter()
        .filter(|m| m["role"] == "assistant")
        .collect()
}

const FIELDS: [&str; 4] = [
    "reasoning_content",
    "reasoning",
    "reasoning_details",
    "thinking_blocks",
];

#[tokio::test]
async fn every_chat_service_gets_its_reasoning_back_for_this_turn_only() {
    let details = json!([{"type":"reasoning.encrypted","index":0,"data":"opaque"}]);
    let blocks = json!([{"type":"thinking","thinking":"plan","signature":"s"}]);
    for (field, value) in [
        ("reasoning_content", json!("plan")),
        ("reasoning", json!("plan")),
        ("reasoning_details", details),
        ("thinking_blocks", blocks),
    ] {
        let provider = ScriptedProvider::start(vec![
            step("c1", &[json!({field: value})]),
            step("c2", &[]),
            answer("done"),
            answer("later"),
        ])
        .await;
        let mut h = harness(&provider);
        h.run().await.0.unwrap();
        h.run().await.0.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 4, "{field}");
        assert!(replies(&requests[0]).is_empty());
        assert_eq!(replies(&requests[1])[0][field], value);
        let third = replies(&requests[2]);
        assert_eq!(third[0][field], value, "still there two steps later");
        for name in FIELDS {
            // A reply without reasoning does not get an invented one, and
            // the next question starts afresh.
            assert!(third[1].get(name).is_none(), "{field}: {name}");
            assert!(name == field || third[0].get(name).is_none());
            for old in replies(&requests[3]) {
                assert!(old.get(name).is_none(), "{field}: {name} outlived its turn");
            }
        }
    }
}

#[tokio::test]
async fn a_service_that_refuses_the_field_is_asked_again_without_it_only_once() {
    let think = json!({"reasoning_content":"plan"});
    let refusal = r#"{"error":{"message":"Unknown field reasoning_content"}}"#;
    let known = LearnedReasoning::default();
    let provider = ScriptedProvider::start(vec![
        step("c1", std::slice::from_ref(&think)),
        Response::http_error(400, refusal),
        step("c2", std::slice::from_ref(&think)),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    h.engine.client = h.engine.client.clone().with_learned_reasoning(known);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let returned: Vec<_> = requests
        .iter()
        .map(|r| {
            replies(r)
                .iter()
                .any(|m| m.get("reasoning_content").is_some())
        })
        .collect();
    assert_eq!(returned, [false, true, false, false]);

    // When the second try fails too, the first error is the honest one.
    let provider = ScriptedProvider::start(vec![
        step("c1", std::slice::from_ref(&think)),
        Response::http_error(400, refusal),
        Response::http_error(400, r#"{"error":{"message":"second problem"}}"#),
        step("c3", &[think]),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    let error = h.run().await.0.unwrap_err();
    assert!(error.contains("Unknown field"), "{error}");
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 5);
    assert_eq!(
        replies(&requests[4]).last().unwrap()["reasoning_content"],
        "plan"
    );
}

#[tokio::test]
async fn rejection_requires_the_right_field_status_and_no_retry_after() {
    let refused = r#"{"detail":[{"loc":["body","messages",1,"reasoning"]}]}"#;
    for (status, body, headers, retry) in [
        (422, refused, "", true),
        (400, refused, "Retry-After: 60\r\n", false),
        (403, refused, "", false),
        (
            400,
            r#"{"error":{"message":"Unknown field reasoning_effort"}}"#,
            "",
            false,
        ),
    ] {
        let mut error = Response::http_error(status, body);
        error.extra_headers = headers;
        let mut script = vec![step("c1", &[json!({"reasoning":"plan"})]), error];
        if retry {
            script.push(answer("done"));
        }
        let provider = ScriptedProvider::start(script).await;
        let mut h = harness(&provider);
        let result = h.run().await.0;
        assert_eq!(result.is_ok(), retry, "{status} {result:?}");
        if let Err(message) = result {
            assert!(message.contains(&status.to_string()), "{message}");
        }
        let requests = provider.finish().await;
        assert_eq!(requests.len(), if retry { 3 } else { 2 });
        if retry {
            assert!(replies(&requests[2])[0].get("reasoning").is_none());
        }
    }
}

#[tokio::test]
async fn a_strict_service_gets_the_field_on_older_replies_too() {
    let strict = r#"{"error":{"message":"The `reasoning_content` in the thinking mode must be passed back to the API."}}"#;
    let provider = ScriptedProvider::start(vec![
        answer("hello"),
        Response::http_error(400, strict),
        step("c1", &[json!({"reasoning_content":"plan"})]),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    h.run().await.0.unwrap();
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    assert!(replies(&requests[1])[0].get("reasoning_content").is_none());
    assert_eq!(replies(&requests[2])[0]["reasoning_content"], "");
    let last = replies(&requests[3]);
    assert_eq!(last[0]["reasoning_content"], "");
    assert_eq!(last[1]["reasoning_content"], "plan");
}

#[tokio::test]
async fn another_account_never_receives_the_reasoning() {
    let provider = ScriptedProvider::start(vec![
        step("c1", &[json!({"reasoning_content":"plan"})]),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    h.run().await.0.unwrap();
    provider.finish().await;
    let prior = h.engine.messages.clone();
    assert!(h.engine.client.returned_tokens("test-model", &prior) > 0);
    assert_eq!(h.engine.client.returned_tokens("other", &prior), 0);
    let child = h.engine.client.child_client();
    assert_eq!(child.returned_tokens("test-model", &prior), 0);
    // An account switch goes through the same call.
    h.engine.client.begin_provider_turn("test-model", &prior);
    assert_eq!(h.engine.client.returned_tokens("test-model", &prior), 0);
}

#[tokio::test]
async fn resuming_public_history_never_reuses_a_previous_turns_private_batch() {
    use super::resume::{ResumeConfig, ResumeOutcome};
    for resume in [true, false] {
        let provider = ScriptedProvider::start(vec![
            step(
                "old",
                &[json!({"reasoning_content":"private-before-interruption"})],
            ),
            answer("observed"),
            step("new", &[json!({"reasoning_content":"new-batch"})]),
            answer("done"),
        ])
        .await;
        let mut h = harness(&provider);
        h.run().await.0.unwrap();
        h.engine
            .journal
            .emit("turn_start", json!({"turn_id":"paused"}))
            .unwrap();
        h.engine
            .journal
            .emit("user", json!({"turn_id":"paused","text":"read again"}))
            .unwrap();
        if resume {
            let outcome = h
                .engine
                .resume_open_turn_with_config(ResumeConfig::disabled(), 1000.0, &mut |_| {})
                .await
                .unwrap();
            assert_eq!(outcome, ResumeOutcome::Resuming);
        } else {
            h.run().await.0.unwrap();
        }
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 4);
        assert_eq!(
            replies(&requests[1])[0]["reasoning_content"],
            "private-before-interruption"
        );
        for request in &requests[2..] {
            assert!(!request.to_string().contains("private-before-interruption"));
            assert!(request["messages"].to_string().contains("oak"));
        }
        assert_eq!(
            replies(&requests[3]).last().unwrap()["reasoning_content"],
            "new-batch"
        );
    }
}

#[tokio::test]
async fn reasoning_that_would_crowd_out_the_window_is_not_returned() {
    let long = "thought ".repeat(9_000);
    let provider = ScriptedProvider::start(vec![
        step("c1", &[json!({"reasoning_content":"short"})]),
        step("c2", &[json!({"reasoning_content":long})]),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    h.engine = h.engine.with_model_limits(crate::provider::ModelLimits {
        context_length: Some(40_000),
        ..Default::default()
    });
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(replies(&requests[1])[0]["reasoning_content"], "short");
    for reply in replies(&requests[2]) {
        assert!(reply.get("reasoning_content").is_none());
    }
}

fn anthropic(blocks: &[(Value, Vec<Value>)], stop: &str) -> Response {
    let mut body = frame(
        json!({"type":"message_start","message":{"usage":{"input_tokens":2,"output_tokens":0}}}),
    );
    for (index, (start, deltas)) in blocks.iter().enumerate() {
        body += &frame(json!({"type":"content_block_start","index":index,"content_block":start}));
        for delta in deltas {
            body += &frame(json!({"type":"content_block_delta","index":index,"delta":delta}));
        }
        body += &frame(json!({"type":"content_block_stop","index":index}));
    }
    body += &frame(
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":1}}),
    );
    Response::sse(body + &frame(json!({"type":"message_stop"})))
}

fn anthropic_step(id: &str) -> Response {
    anthropic(
        &[
            (
                json!({"type":"thinking","thinking":"","signature":""}),
                vec![
                    json!({"type":"thinking_delta","thinking":"plan"}),
                    json!({"type":"signature_delta","signature":"s1"}),
                ],
            ),
            (
                json!({"type":"text","text":""}),
                vec![json!({"type":"text_delta","text":"Reading"})],
            ),
            (json!({"type":"redacted_thinking","data":"d"}), vec![]),
            (
                json!({"type":"tool_use","id":id,"name":"read","input":{}}),
                vec![json!({"type":"input_json_delta","partial_json":"{\"path\":\"note.txt\"}"})],
            ),
        ],
        "tool_use",
    )
}

fn anthropic_done() -> Response {
    let text = json!({"type":"text_delta","text":"done"});
    anthropic(
        &[(json!({"type":"text","text":""}), vec![text])],
        "end_turn",
    )
}

#[tokio::test]
async fn anthropic_thinking_returns_signed_and_in_its_own_order() {
    let provider = ScriptedProvider::start(vec![anthropic_step("wire"), anthropic_done()]).await;
    let mut h = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    std::fs::write(h.workspace.path().join("note.txt"), "oak").unwrap();
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let content = replies(&requests[1])[0]["content"].as_array().unwrap();
    let kinds: Vec<_> = content
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["thinking", "text", "redacted_thinking", "tool_use"]);
    assert_eq!(
        content[0],
        json!({"type":"thinking","thinking":"plan","signature":"s1"})
    );
    assert_ne!(content[3]["id"], "wire", "the engine names the calls");
}

#[tokio::test]
async fn projected_anthropic_summary_keeps_its_signature_only_on_the_wire() {
    let provider = ScriptedProvider::start(vec![
        anthropic_step("wire"),
        anthropic_done(),
        anthropic_done(),
    ])
    .await;
    let mut h =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::Anthropic, "claude-opus-4-6");
    super::tests::enable_test_spine(&mut h);
    std::fs::write(h.workspace.path().join("note.txt"), "oak").unwrap();
    h.engine = h.engine.with_session_effort(Some("high"));
    let (result, events) = h.run().await;
    result.unwrap();
    assert!(events
        .iter()
        .any(|e| matches!(e, EngineEvent::ReasoningDelta {
        text, summary: true, ..
    } if text == "plan")));
    assert!(!events.iter().any(|e| matches!(
        e,
        EngineEvent::Provider(crate::provider::ProviderEvent::Thinking {
            signature: Some(_),
            ..
        })
    )));
    for row in h.events().iter().filter(|r| r.kind() == Some("assistant")) {
        assert_eq!(row.get("thinking_signature"), Some(&Value::Null));
        assert!(!format!("{row:?}").contains("redacted_thinking"));
    }
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let blocks = &replies(&requests[1])[0]["content"];
    assert_eq!(
        blocks[0],
        json!({"type":"thinking","thinking":"plan","signature":"s1"})
    );
    assert_eq!(blocks[2], json!({"type":"redacted_thinking","data":"d"}));
    for old in replies(&requests[2]) {
        assert!(!old.to_string().contains("\"signature\""));
        assert!(!old.to_string().contains("redacted_thinking"));
    }
}

#[tokio::test]
async fn refused_anthropic_thinking_does_not_end_the_turn() {
    let refusal = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.1.content.0: Invalid `signature` in `thinking` block"}}"#;
    let provider = ScriptedProvider::start(vec![
        anthropic_step("wire1"),
        Response::http_error(400, refusal),
        anthropic_step("wire2"),
        anthropic_done(),
    ])
    .await;
    let mut h = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    std::fs::write(h.workspace.path().join("note.txt"), "oak").unwrap();
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let thinking = |r: &Value| r["messages"].to_string().contains("\"signature\"");
    let returned: Vec<_> = requests.iter().map(thinking).collect();
    assert_eq!(returned, [false, true, false, false]);
}

#[tokio::test]
async fn reasoning_is_shown_as_it_arrives_and_says_what_it_is() {
    let provider = ScriptedProvider::start(vec![step(
        "c1",
        &[
            json!({"reasoning_content":"first "}),
            json!({"reasoning_content":"second"}),
        ],
    ), step("c2", &[
        json!({"reasoning_details":[{"type":"reasoning.summary","index":0,"summary":"short"}]}),
    ]), step("c3", &[
        json!({"content":[{"type":"thinking","thinking":[{"type":"text","text":"listed"}]}]}),
    ]), answer("done")])
    .await;
    let mut h = harness(&provider);
    let (result, events) = h.run().await;
    result.unwrap();
    provider.finish().await;
    let mut shown = Vec::new();
    let mut requests = std::collections::BTreeSet::new();
    for event in events {
        if let EngineEvent::ReasoningDelta {
            text,
            summary,
            request_id,
            ..
        } = event
        {
            requests.insert(request_id);
            shown.push((text, summary));
        }
    }
    let shown: Vec<_> = shown.iter().map(|(t, s)| (t.as_str(), *s)).collect();
    assert_eq!(
        shown,
        [
            ("first ", false),
            ("second", false),
            ("short", true),
            ("listed", false)
        ]
    );
    assert_eq!(requests.len(), 3);
}

#[tokio::test]
async fn a_chat_level_is_sent_only_when_chosen_and_listed() {
    for (choice, sent) in [
        (None, Value::Null),
        (Some("default"), Value::Null),
        (Some("medium"), Value::Null),
        (Some("max"), json!("max")),
        (Some("none"), json!("none")),
    ] {
        let provider = ScriptedProvider::start(vec![answer("ok")]).await;
        let mut h = Harness::new(&provider);
        let control = ReasoningControl::new(
            ReasoningField::ReasoningEffort,
            [
                ReasoningLevel::None,
                ReasoningLevel::Low,
                ReasoningLevel::Max,
            ],
            None,
            ReasoningOrigin::Reported,
        )
        .unwrap();
        h.engine.client = h
            .engine
            .client
            .clone()
            .with_chat_reasoning("test-model", control);
        h.engine = h.engine.with_session_effort(choice);
        h.run().await.0.unwrap();
        assert_eq!(
            provider.finish().await[0]["reasoning_effort"],
            sent,
            "{choice:?}"
        );
    }
}

#[tokio::test]
async fn replay_payloads_never_reach_finish_metadata_events_or_journals() {
    let opaque = "private-opaque-917";
    let signed = "private-signature-327";
    let details = json!([{"type":"reasoning.encrypted","index":0,"data":opaque,"text":opaque}]);
    let tool = json!({"index":0,"id":"wire","extra_content":{"google":{"thought_signature":signed}},
        "function":{"name":"read","arguments":"{\"path\":\"note.txt\"}"}});
    let body = frame(json!({"choices":[{"delta":{
        "reasoning_content":"plan","reasoning_signature":signed}}]}))
        + &frame(json!({"choices":[{"finish_reason":"tool_calls","delta":{
        "reasoning_details":details,"tool_calls":[tool]}}]}))
        + "data: [DONE]\n\n";
    let provider = ScriptedProvider::start(vec![Response::sse(body), answer("done")]).await;
    let mut h = harness(&provider);
    let (result, events) = h.run().await;
    result.unwrap();
    let requests = provider.finish().await;
    let assistant = replies(&requests[1])[0];
    assert_eq!(assistant["reasoning_details"], details);
    assert!(assistant.get("reasoning_signature").is_none());
    assert!(assistant.get("reasoning_content").is_none());
    assert_eq!(
        assistant["tool_calls"][0]["extra_content"],
        tool["extra_content"]
    );
    for protected in [opaque, signed] {
        assert!(!format!("{events:?}").contains(protected));
        assert!(!format!("{:?}", h.events()).contains(protected));
    }
}

#[tokio::test]
async fn echoed_reasoning_never_reaches_diagnostics() {
    let marker = "protected-echo-451";
    let refusal = json!({"error":{"message":"Unknown field reasoning_content",
        "input":{"reasoning_content":marker}}});
    let provider = ScriptedProvider::start(vec![
        step("c1", &[json!({"reasoning_content":marker})]),
        Response::http_error(400, refusal.to_string()),
        Response::http_error(422, "another error"),
    ])
    .await;
    let mut h = harness(&provider);
    let (result, events) = h.run().await;
    let error = result.unwrap_err();
    assert!(error.contains("Unknown field"));
    assert!(!error.contains(marker));
    for event in events {
        if let EngineEvent::Provider(crate::provider::ProviderEvent::Error(message)) = event {
            assert!(!message.contains(marker));
        }
    }
    for row in h
        .events()
        .iter()
        .filter(|row| row.kind() != Some("assistant"))
    {
        assert!(!format!("{row:?}").contains(marker));
    }
    assert_eq!(provider.finish().await.len(), 3);
}

#[tokio::test]
async fn a_stream_error_cannot_echo_a_signature() {
    let marker = "protected-echo-554";
    let provider = ScriptedProvider::start(vec![
        step(
            "c1",
            &[json!({"reasoning_details":[{"type":"reasoning.encrypted","data":marker}]})],
        ),
        Response::sse(frame(json!({"error":{"message":marker}}))),
    ])
    .await;
    let mut h = harness(&provider);
    let (result, events) = h.run().await;
    // A provider error after dispatch is terminal. Unlike a broken
    // transport it must not start a second request.
    let error = result.unwrap_err();
    assert!(error.contains("details withheld"), "{error}");
    assert!(!error.contains(marker));
    assert!(!format!("{events:?}").contains(marker));
    assert!(!format!("{:?}", h.events()).contains(marker));
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    assert!(requests[1].to_string().contains(marker));
}

#[tokio::test]
async fn a_failed_stream_does_not_contribute_to_the_next_tool_batch() {
    let incomplete = frame(json!({"choices":[{"delta":{"reasoning_content":"failed",
        "tool_calls":[{"id":"discard","index":0,"function":{"name":"read","arguments":"{}"}}]}}]}));
    // A clean HTTP EOF without [DONE] is terminal. It must not publish the
    // provisional call or leave replay data for a later user request.
    let provider = ScriptedProvider::start(vec![
        Response::sse(incomplete.clone()),
        step("ok", &[]),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    assert!(h
        .run()
        .await
        .0
        .unwrap_err()
        .contains("incomplete provider stream"));
    assert!(!h.events().iter().any(|e| e.kind() == Some("action")));
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert!(replies(&requests[2])
        .iter()
        .all(|m| m.get("reasoning_content").is_none()));

    // A provider error before the first dispatch is retryable. Only the
    // completed second attempt can contribute reasoning to the next batch.
    let failed = incomplete + &frame(json!({"error":{"message":"stream fault"}}));
    let provider = ScriptedProvider::start(vec![
        Response::sse(failed),
        step("c1", &[json!({"reasoning_content":"first"})]),
        step("c2", &[json!({"reasoning_content":"second"})]),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests[0], requests[1]);
    assert_eq!(replies(&requests[2])[0]["reasoning_content"], "first");
    let last = replies(&requests[3]);
    assert_eq!(last[0]["reasoning_content"], "first");
    assert_eq!(last[1]["reasoning_content"], "second");
    assert!(!requests[3].to_string().contains("\"failed\""));
}

#[tokio::test]
async fn reasoning_reserves_input_even_when_output_has_its_own_window() {
    let mut measurements = vec![];
    for len in [0, 15_000] {
        let provider = ScriptedProvider::start(vec![
            step("c1", &[json!({"reasoning_content":"x".repeat(len)})]),
            answer("done"),
        ])
        .await;
        let mut h = harness(&provider);
        super::tests::enable_test_spine(&mut h);
        h.engine = h.engine.with_model_limits(crate::provider::ModelLimits {
            max_input_tokens: Some(40_000),
            ..Default::default()
        });
        h.run().await.0.unwrap();
        let requests = provider.finish().await;
        assert_eq!(
            replies(&requests[1])[0]["reasoning_content"]
                .as_str()
                .map_or(0, str::len),
            len
        );
        let rows = h.events();
        let request = rows
            .iter()
            .rev()
            .find(|r| r.kind() == Some("provider_request"))
            .unwrap();
        measurements.push((
            request.get("context_budget").unwrap()["available"]
                .as_u64()
                .unwrap(),
            request
                .get("estimated_input_tokens")
                .unwrap()
                .as_u64()
                .unwrap(),
        ));
    }
    assert_eq!(measurements[0].0 - measurements[1].0, 8192);
    assert!((5000..=5015).contains(&(measurements[1].1 - measurements[0].1)));
}

#[test]
fn replay_does_not_consume_the_clamped_output_reserve() {
    use super::context_pipeline::{ContextWindow, RequestReserve};
    let window = ContextWindow::Model(48_000);
    let available = |replay| {
        let (input, output) = window.for_assembly(RequestReserve {
            output: Some(24_000),
            replay,
            media: Default::default(),
        });
        crate::context_budget::input_allowance(input, output)
            .unwrap()
            .1
    };
    assert_eq!(available(0), 30_976);
    assert_eq!(available(0) - available(12_288), 12_288);
}

#[test]
fn compacted_batches_cannot_starve_the_next_request() {
    use super::context_pipeline::{ContextWindow, RequestReserve};
    let window = ContextWindow::Model(20_480);
    assert_eq!(window.input_room(None), 12_630);
    let room = |total| {
        let (size, output) = window.for_assembly(RequestReserve {
            output: None,
            replay: window.replay_reserve(None, total),
            media: Default::default(),
        });
        crate::context_budget::input_allowance(size, output)
            .unwrap()
            .1
    };
    // A real 20K session needed 6,548 tokens even at the static floor.
    // The projected request returned only a fraction of the raw 4K+.
    assert_eq!(room(1), 10_582);
    assert!(room(4_097) >= 9_473);
    assert!(room(22_000) >= 9_473);
    assert_eq!(ContextWindow::Model(2_048).replay_reserve(None, 3), 0);
}

#[tokio::test]
async fn oversized_return_keeps_the_tool_exchange_without_exceeding_input() {
    let provider = ScriptedProvider::start(vec![
        step("full", &[json!({"reasoning_content":"z".repeat(75_000)})]),
        answer("done"),
    ])
    .await;
    let mut h = harness(&provider);
    super::tests::enable_test_spine(&mut h);
    h.engine = h.engine.with_model_limits(crate::provider::ModelLimits {
        context_length: Some(20_480),
        ..Default::default()
    });
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let last = &requests[1];
    assert!(last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role"] == "tool"));
    assert!(!last.to_string().contains("zzzz"));
    let events = h.events();
    let request = events
        .iter()
        .rev()
        .find(|r| r.kind() == Some("provider_request"))
        .unwrap();
    assert!(
        request
            .get("estimated_input_tokens")
            .and_then(Value::as_u64)
            .unwrap()
            <= 12_630
    );
}

#[test]
fn handoff_reclaims_only_unspent_replay_inside_both_limits() {
    use super::context_pipeline::{ContextWindow, RequestReserve};
    for window in [
        ContextWindow::Model(24576),
        ContextWindow::Input {
            tokens: 20480,
            shared: None,
        },
    ] {
        let reserve = RequestReserve {
            output: Some(8192),
            replay: 4096,
            media: Default::default(),
        };
        let room = window.input_room(reserve.output);
        let allowed = |assembled, target, returned| {
            window.handoff_allowance(reserve, assembled, target, returned)
        };
        let base = room - reserve.replay;
        assert_eq!(allowed(base, None, 1024), room - 1024);
        assert_eq!(allowed(base - 50, None, 0), room - 50);
        assert_eq!(allowed(base - 50, None, 1024), room - 1074);
        assert_eq!(allowed(base + 50, None, 1024), room - 1024);
        assert_eq!(allowed(base, Some(base + 700), 1024), base + 700);
        assert_eq!(allowed(base, Some(base - 50), 0), base);
        assert_eq!(allowed(base, None, reserve.replay + 1), base);
        assert_eq!(window.handoff_allowance(None.into(), base, None, 0), base);
    }
}

/// The journal masks anything shaped like a credential, which includes
/// ordinary code. The exchange must still continue with its reasoning.
#[tokio::test]
async fn code_that_looks_like_a_secret_keeps_its_reasoning() {
    let code = "let token = getAuthenticationTokenFromStore();";
    let arguments = json!({"pattern":code}).to_string();
    let search = frame(
        json!({"choices":[{"delta":{"reasoning_content":"plan","tool_calls":[{"index":0,"id":"c1",
        "function":{"name":"grep","arguments":arguments}}]}}]}),
    ) + &frame(json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}))
        + "data: [DONE]\n\n";
    let provider = ScriptedProvider::start(vec![Response::sse(search), answer("done")]).await;
    let mut h = harness(&provider);
    super::tests::enable_test_spine(&mut h);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let reply = replies(&requests[1])[0];
    assert!(!reply["tool_calls"].to_string().contains(code), "{reply}");
    assert_eq!(reply["reasoning_content"], "plan");
}

#[tokio::test]
async fn a_service_error_after_reasoning_still_says_what_is_wrong() {
    let reason = "This model's maximum context length is 131072 tokens";
    let provider = ScriptedProvider::start(vec![
        step(
            "c1",
            &[json!({"reasoning_content":"I will read the note first."})],
        ),
        Response::http_error(400, json!({"error":{"message":reason}}).to_string()),
    ])
    .await;
    let mut h = harness(&provider);
    let error = h.run().await.0.unwrap_err();
    assert!(error.contains("131072"), "{error}");
    provider.finish().await;
}

/// The same rule on the ChatGPT route, which used to end the turn here once
/// the tool had already run.
#[tokio::test]
async fn code_that_looks_like_a_secret_does_not_end_a_responses_turn() {
    let code = "let token = getAuthenticationTokenFromStore();";
    let arguments = json!({"pattern":code}).to_string();
    let item = json!({"type":"function_call","id":"fc_1","call_id":"c1",
        "name":"grep","namespace":"kepik","arguments":arguments});
    let search = frame(json!({"type":"response.output_item.added","output_index":0,"item":item}))
        + &frame(
            json!({"type":"response.function_call_arguments.done","item_id":"fc_1",
            "output_index":0,"arguments":arguments}),
        )
        + &frame(json!({"type":"response.completed",
            "response":{"status":"completed","output":[item]}}));
    let done = frame(json!({"type":"response.output_text.delta","delta":"Found."}))
        + &frame(
            json!({"type":"response.completed","response":{"status":"completed","output":[]}}),
        );
    let provider = ScriptedProvider::start(vec![Response::sse(search), Response::sse(done)]).await;
    let mut h = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    h.engine.client = h.engine.client.with_stateless_tools(Default::default());
    super::tests::enable_test_spine(&mut h);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let input = requests[1]["input"].as_array().unwrap();
    assert!(input
        .iter()
        .any(|v| v["type"] == "function_call_output" && v["call_id"] == "c1"));
}

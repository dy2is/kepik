//! Whole turns on the direct Google Gemini route, against loopback fixtures.
use super::resume::{ResumeConfig, ResumeOutcome};
use super::tests::{answer, enable_test_spine, Harness, Response, ScriptedProvider};
use super::*;
use serde_json::{json, Value};

const NEON: &str = "gemini-4-neon";
const SIGNATURE: &str = "c2lnbmF0dXJlLXRoYXQtbXVzdC1ub3QtbGVhaw==";

fn chunk(parts: Value) -> String {
    let content = json!({"role": "model", "parts": parts});
    format!(
        "data: {}\n\n",
        json!({"candidates": [{"content": content}]})
    )
}

fn finish(reason: &str, usage: Value) -> String {
    let value = json!({"candidates": [{"finishReason": reason}], "usageMetadata": usage});
    format!("data: {value}\n\n")
}

/// One SSE chunk for each part, so nothing depends on how Google groups them.
fn reply(parts: &[Value]) -> Response {
    let mut body: String = parts.iter().map(|part| chunk(json!([part]))).collect();
    body += &finish(
        "STOP",
        json!({"promptTokenCount": 100, "candidatesTokenCount": 5, "thoughtsTokenCount": 40,
            "totalTokenCount": 145}),
    );
    Response::sse(body)
}

fn read(id: Option<&str>, path: &str, signature: Option<&str>) -> Value {
    let mut part = json!({"functionCall": {"name": "read", "args": {"path": path}}});
    if let Some(id) = id {
        part["functionCall"]["id"] = json!(id);
    }
    if let Some(signature) = signature {
        part["thoughtSignature"] = json!(signature);
    }
    part
}

fn harness(provider: &ScriptedProvider, model: &str) -> Harness {
    let h =
        Harness::with_host_model_and_protocol(provider, ProviderProtocol::Gemini, model, |host| {
            Box::new(host.with_read_only_tools())
        });
    for (name, text) in [("a.txt", "oak"), ("b.txt", "elm")] {
        std::fs::write(h.workspace.path().join(name), text).unwrap();
    }
    h
}

/// The result parts of one user content, as (id, name, key, text).
fn results(content: &Value) -> Vec<(Value, String, String, String)> {
    assert_eq!(content["role"], "user", "{content}");
    let parts = content["parts"].as_array().unwrap();
    parts
        .iter()
        .map(|part| {
            let result = &part["functionResponse"];
            let response = result["response"].as_object().unwrap();
            assert_eq!(response.len(), 1);
            let (key, text) = response.iter().next().unwrap();
            (
                result["id"].clone(),
                result["name"].as_str().unwrap().to_owned(),
                key.clone(),
                text.as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_turn_with_a_parallel_batch_returns_every_part_in_place() {
    for with_ids in [true, false] {
        let id = |id: &'static str| with_ids.then_some(id);
        let first = [
            json!({"text": "Compare both files", "thought": true}),
            json!({"text": "Reading."}),
            read(id("g-1"), "a.txt", Some(SIGNATURE)),
            read(id("g-2"), "missing.txt", None),
            read(id("g-3"), "b.txt", None),
            json!({"text": "", "thoughtSignature": "ZW1wdHktc2lnbmVkLXBhcnQ="}),
        ];
        let second = [read(id("g-4"), "b.txt", Some("c2Vjb25kLXNpZ25hdHVyZQ=="))];
        let provider = ScriptedProvider::start(vec![
            reply(&first),
            reply(&second),
            reply(&[json!({"text": "done", "thoughtSignature": SIGNATURE})]),
            reply(&[json!({"text": "later"})]),
        ])
        .await;
        let mut h = harness(&provider, NEON);
        let (result, events) = h.run().await;
        result.unwrap();
        h.run().await.0.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 4);

        for request in &requests {
            let config = &request["generationConfig"];
            assert_eq!(
                config,
                &json!({"thinkingConfig": {"includeThoughts": true}})
            );
            let tools = request["tools"][0]["functionDeclarations"].as_array();
            assert!(tools.unwrap().iter().any(|tool| tool["name"] == "read"
                && tool["parametersJsonSchema"]["type"] == "object"
                && tool.get("parameters").is_none()));
        }
        let first_contents = requests[0]["contents"].as_array().unwrap();
        assert_eq!(first_contents.len(), 1);

        // The second request: the exact reply, then all results in one
        // content in the order of the calls.
        let contents = requests[1]["contents"].as_array().unwrap();
        // The engine's own advice about the missing file comes after them.
        assert_eq!(contents.len(), 4, "{contents:#?}");
        let note = contents[3]["parts"][0]["text"].as_str().unwrap();
        assert!(note.starts_with("<system-note>"), "{note}");
        assert_eq!(contents[0], first_contents[0]);
        assert_eq!(contents[1], json!({"role": "model", "parts": first}));
        let batch = results(&contents[2]);
        let wire = |id: &str| if with_ids { json!(id) } else { Value::Null };
        let ids: Vec<_> = batch.iter().map(|result| result.0.clone()).collect();
        assert_eq!(ids, [wire("g-1"), wire("g-2"), wire("g-3")]);
        let keys: Vec<_> = batch.iter().map(|result| result.2.as_str()).collect();
        assert_eq!(keys, ["content", "error", "content"]);
        assert!(batch.iter().all(|result| result.1 == "read"));
        assert!(batch[0].3.contains("oak") && batch[2].3.contains("elm"));

        // The third request only adds to it.
        let third = requests[2]["contents"].as_array().unwrap();
        assert_eq!(third[..3], contents[..3]);
        assert_eq!(third.len(), 5);
        assert_eq!(third[3], json!({"role": "model", "parts": second}));
        assert_eq!(results(&third[4])[0].0, wire("g-4"));

        // The next question carries no signature: Google does not check
        // older turns and Kepik does not keep them.
        let next = requests[3]["contents"].to_string();
        assert!(!next.contains("thoughtSignature"), "{next}");
        assert!(next.contains("functionResponse") && !next.contains("\"id\""));
        let prior = results(&requests[3]["contents"][2]);
        assert_eq!(prior[0].2, "content");
        assert_eq!(prior[1].2, "error");
        assert_eq!(prior[2].2, "content");

        // Local IDs never travel, and signatures never leave the client.
        let sent = json!(requests).to_string();
        assert!(
            !sent.contains("local-") && !sent.contains("call_"),
            "{sent}"
        );
        let shown = format!("{events:?}{:?}", h.events());
        for private in [SIGNATURE, "ZW1wdHktc2lnbmVk", "c2Vjb25kLXNpZ25h"] {
            assert!(!shown.contains(private), "{private}");
        }
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ReasoningDelta { text, summary: true, .. } if text == "Compare both files"
        )));
    }
}

#[tokio::test]
async fn the_project_layout_returns_the_signature_too() {
    let provider = ScriptedProvider::start(vec![
        reply(&[
            json!({"text": "Reading.\n"}),
            read(Some("g-1"), "a.txt", Some(SIGNATURE)),
        ]),
        reply(&[json!({"text": "done"})]),
    ])
    .await;
    let mut h = harness(&provider, NEON);
    enable_test_spine(&mut h);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let contents = requests[1]["contents"].as_array().unwrap();
    let at = contents
        .iter()
        .position(|content| content["role"] == "model")
        .unwrap();
    assert_eq!(
        contents[at]["parts"],
        json!([{"text": "Reading.\n"}, read(Some("g-1"), "a.txt", Some(SIGNATURE))])
    );
    assert_eq!(results(&contents[at + 1])[0].0, "g-1");
}

#[tokio::test]
async fn a_conversation_from_another_model_continues_with_its_calls() {
    // A finished turn of a Chat model with a call, then Gemini.
    let chat = ScriptedProvider::start(vec![
        Response::sse(
            [
                json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "chat-id",
                    "function": {"name": "read", "arguments": "{\"path\":\"a.txt\"}"}}]}}]}),
                json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            ]
            .map(|value| format!("data: {value}\n\n"))
            .concat()
                + "data: [DONE]\n\n",
        ),
        answer("oak"),
    ])
    .await;
    let mut h = Harness::new(&chat);
    std::fs::write(h.workspace.path().join("a.txt"), "oak").unwrap();
    h.run().await.0.unwrap();
    chat.finish().await;

    let provider = ScriptedProvider::start(vec![
        reply(&[read(None, "a.txt", Some(SIGNATURE))]),
        reply(&[json!({"text": "done"})]),
    ])
    .await;
    h.engine.client = ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::Gemini);
    h.engine.model = NEON.into();
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    let contents = requests[0]["contents"].as_array().unwrap();
    assert_eq!(
        contents[1]["parts"],
        json!([{"functionCall": {"name": "read", "args": {"path": "a.txt"}}}]),
        "an older turn needs no signature"
    );
    assert!(results(&contents[2])[0].3.contains("oak"));
    let wire = requests[1]["contents"].to_string();
    assert!(wire.contains(SIGNATURE) && !wire.contains("skip_thought"));
    assert!(!wire.contains("chat-id"));
}

#[tokio::test]
async fn a_resumed_turn_marks_the_calls_it_cannot_sign() {
    for (model, marked) in [(NEON, true), ("gemini-2.5-pro", false)] {
        let provider = ScriptedProvider::start(vec![reply(&[json!({"text": "done"})])]).await;
        let mut h = harness(&provider, model);
        let calls = ["one", "two"]
            .map(|id| json!({"id": id, "name": "read", "arguments": {"path": "a.txt"}}));
        for (kind, row) in [
            ("turn_start", json!({"turn_id": "t"})),
            ("user", json!({"turn_id": "t", "text": "read twice"})),
            (
                "assistant",
                json!({"turn_id": "t", "text": "", "tool_calls": calls}),
            ),
        ] {
            h.engine.journal.emit(kind, row).unwrap();
        }
        for (id, status, text) in [("one", "succeeded", "oak"), ("two", "failed", "missing")] {
            for (kind, row) in [
                (
                    "action",
                    json!({"turn_id": "t", "call_id": id, "tool": "read",
                        "arguments": {"path": "a.txt"}}),
                ),
                (
                    "tool_result",
                    json!({"turn_id": "t", "call_id": id, "name": "read",
                        "status": status, "executed": true, "text": text}),
                ),
            ] {
                h.engine.journal.emit(kind, row).unwrap();
            }
        }
        let outcome = h
            .engine
            .resume_open_turn_with_config(ResumeConfig::disabled(), 1000.0, &mut |_| {})
            .await
            .unwrap();
        assert_eq!(outcome, ResumeOutcome::Resuming);
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 1);
        let calls = requests[0]["contents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|content| content["role"] == "model")
            .unwrap()["parts"]
            .clone();
        assert_eq!(
            calls[0]["thoughtSignature"],
            if marked {
                json!("skip_thought_signature_validator")
            } else {
                Value::Null
            },
            "{model}"
        );
        assert!(calls[1].get("thoughtSignature").is_none());
        assert!(calls[1]["functionCall"].is_object());
        let prior = results(&requests[0]["contents"][2]);
        assert_eq!(prior[0].2, "content");
        assert_eq!(prior[1].2, "error");
    }
}

#[tokio::test]
async fn a_chosen_level_is_sent_only_where_it_is_listed() {
    for (model, choice, sent) in [
        (NEON, Some("xhigh"), json!("xhigh")),
        (NEON, Some("default"), Value::Null),
        (NEON, Some("off"), Value::Null),
        (NEON, Some("minimal"), Value::Null),
        ("gemini-3.1-flash-lite", Some("minimal"), json!("minimal")),
        ("gemini-2.5-pro", Some("high"), Value::Null),
        (NEON, None, Value::Null),
    ] {
        let provider = ScriptedProvider::start(vec![reply(&[json!({"text": "ok"})])]).await;
        let mut h = harness(&provider, model);
        h.engine = h.engine.with_session_effort(choice);
        h.run().await.0.unwrap();
        let request = provider.finish().await.remove(0);
        let config = &request["generationConfig"]["thinkingConfig"];
        assert_eq!(config["thinkingLevel"], sent, "{model} {choice:?}");
        assert!(config.get("thinkingBudget").is_none());
        assert_eq!(config.is_null(), model == "gemini-2.5-pro");
    }
}

#[tokio::test]
async fn a_reply_cut_while_thinking_fails_without_running_its_calls() {
    let body = chunk(json!([{"text": "Long plan", "thought": true}]))
        + &chunk(json!([read(None, "a.txt", Some(SIGNATURE))]))
        + &finish("MAX_TOKENS", json!({"thoughtsTokenCount": 900}));
    let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
    let mut h = harness(&provider, NEON);
    let error = h.run().await.0.unwrap_err();
    assert!(
        error.contains("Length") || error.contains("length"),
        "{error}"
    );
    let events = h.events();
    assert!(!events.iter().any(|event| event.kind() == Some("action")));
    assert_eq!(provider.finish().await.len(), 1);
}

#[tokio::test]
async fn a_refused_signature_is_plain_and_never_repeated() {
    let refusal = json!({"error": {"code": 400, "status": "INVALID_ARGUMENT",
        "message": format!("Invalid thought_signature {SIGNATURE} in the 2. content block")}});
    let provider = ScriptedProvider::start(vec![
        reply(&[read(None, "a.txt", Some(SIGNATURE))]),
        Response::http_error(400, refusal.to_string()),
    ])
    .await;
    let mut h = harness(&provider, NEON);
    let (result, events) = h.run().await;
    let error = result.unwrap_err();
    assert!(
        error.contains("Google refused the saved thinking"),
        "{error}"
    );
    let shown = format!("{error}{events:?}{:?}", h.events());
    assert!(!shown.contains(SIGNATURE) && !shown.contains("c2lnbmF0"));
    assert_eq!(provider.finish().await.len(), 2);
}

#[tokio::test]
async fn gemini_stream_refusals_do_not_repeat_the_request() {
    for (failure, reason) in [
        (json!({"promptFeedback":{"blockReason":"SAFETY"}}), "SAFETY"),
        (
            json!({"error":{"code":400,"message":format!("Invalid thought_signature {SIGNATURE}")}}),
            "Google refused the saved thinking",
        ),
        (
            json!({"error":{"code":400,"message":"Invalid thinkingLevel"}}),
            "reasoning setting",
        ),
    ] {
        let body = chunk(json!([read(None, "a.txt", Some(SIGNATURE))]))
            + &format!("data: {failure}\n\n")
            + &finish("STOP", json!({}));
        let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
        let mut h = harness(&provider, NEON);
        let (result, output) = super::tests::RETRY_WAIT_CAP
            .scope(std::time::Duration::from_millis(1), h.run())
            .await;
        let error = result.unwrap_err();
        let events = h.events();
        assert!(!events
            .iter()
            .any(|e| matches!(e.kind(), Some("retry" | "action"))));
        assert!(error.contains(reason));
        assert!(!format!("{error}{events:?}{output:?}").contains(SIGNATURE));
        assert_eq!(provider.finish().await.len(), 1);
    }
}

#[tokio::test]
async fn thinking_tokens_reach_the_usage_people_see() {
    let provider = ScriptedProvider::start(vec![reply(&[json!({"text": "ok"})])]).await;
    let mut h = harness(&provider, NEON);
    h.run().await.0.unwrap();
    provider.finish().await;
    let events = h.events();
    let done = events
        .iter()
        .find(|event| event.kind() == Some("provider_done"))
        .unwrap();
    assert_eq!(done.get("usage").unwrap()["output_tokens"], 45, "{done:?}");
}

#[tokio::test]
async fn a_photo_stays_in_the_question_for_every_step() {
    let signed = [read(None, "a.txt", Some(SIGNATURE))];
    let provider =
        ScriptedProvider::start(vec![reply(&signed), reply(&[json!({"text": "done"})])]).await;
    let mut h = harness(&provider, NEON);
    let photo = crate::provider::MediaPart {
        media_type: "image/png".into(),
        data: "AQID".into(),
    };
    h.engine
        .chat_events_cancellable_with_attachments(
            "Compare.",
            "Compare.",
            vec![photo],
            vec![],
            &TurnCancellation::default(),
            &mut |_| {},
        )
        .await
        .unwrap();
    let requests = provider.finish().await;
    let question = json!({"role": "user", "parts": [{"text": "Compare."},
        {"inlineData": {"mimeType": "image/png", "data": "AQID"}}]});
    for request in &requests {
        assert_eq!(request["contents"][0], question);
    }
    assert_eq!(requests[1]["contents"][1]["parts"], json!(signed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_keeps_its_own_signatures() {
    let call = |name: &str, args: Value| json!({"functionCall": {"name": name, "args": args}});
    let mut spawn = call(
        "spawn",
        json!({"objective": "read it", "task": "read it", "mode": "ro"}),
    );
    spawn["thoughtSignature"] = json!(SIGNATURE);
    let asked = [spawn, call("wait_agent", json!({}))];
    let child = [read(None, "a.txt", Some("Y2hpbGQtc2lnbmF0dXJl"))];
    let provider = ScriptedProvider::start(vec![
        reply(&asked),
        reply(&child),
        reply(&[json!({"text": "## Answer\noak"})]),
        reply(&[json!({"text": "done"})]),
    ])
    .await;
    let mut h = harness(&provider, NEON);
    h.engine = h.engine.with_subagents(true);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    let sent: Vec<_> = requests.iter().map(|r| r["contents"].to_string()).collect();
    let count = |signature: &str| -> Vec<_> {
        sent.iter()
            .map(|text| text.matches(signature).count())
            .collect()
    };
    assert_eq!(count(SIGNATURE), [0, 0, 0, 1]);
    assert_eq!(count("Y2hpbGQtc2lnbmF0dXJl"), [0, 0, 1, 0]);
    let last = requests[3]["contents"].as_array().unwrap();
    assert_eq!(last[1]["parts"], json!(asked));
    let batch = results(&last[2]);
    assert_eq!(
        (batch[0].1.as_str(), batch[1].1.as_str()),
        ("spawn", "wait_agent")
    );
    assert!(batch[1].3.contains("oak"), "{batch:?}");
}

#[test]
fn the_reply_keeps_its_room_when_no_limit_is_sent() {
    let limits = ModelLimits {
        max_input_tokens: Some(1_048_576),
        max_output_tokens: Some(65_536),
        ..Default::default()
    };
    let gemini = Some(ProviderProtocol::Gemini);
    assert_eq!(
        request_output_cap(gemini, None, limits, Some(900_000)),
        None
    );
    assert_eq!(planned_output(gemini, None, limits), Some(65_536));
    assert_eq!(planned_output(gemini, Some(9_000), limits), Some(9_000));
    assert_eq!(planned_output(gemini, None, ModelLimits::default()), None);
    let chat = Some(ProviderProtocol::OpenAi);
    assert_eq!(planned_output(chat, None, limits), None);

    // Google lists no shared window, so the engine has to leave the room.
    for (protocol, room) in [
        (ProviderProtocol::Gemini, 65_536),
        (ProviderProtocol::Anthropic, 0),
    ] {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::with_parts(
            Journal::new(home.path(), "limits").unwrap(),
            FsTool::new(home.path()).unwrap(),
            ProviderClient::with_protocol("http://127.0.0.1:1", "", protocol),
            Box::new(crate::tools::RejectingToolHost),
            NEON,
        )
        .with_model_limits(limits);
        let window = context_pipeline::ContextWindow::for_chat(engine.model_limits);
        assert_eq!(window.output_reserve(65_536), room, "{protocol:?}");
        assert_eq!(window.tokens(), 1_048_576);
    }
}

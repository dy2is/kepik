use super::*;
use crate::ToolStatus;

const NEON: &str = "gemini-4-neon";

fn client() -> ProviderClient {
    ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::Gemini)
}

fn user(text: &str) -> ChatMessage {
    ChatMessage {
        role: "user".into(),
        content: text.into(),
        ..Default::default()
    }
}

fn reply(text: &str, ids: &[&str]) -> ChatMessage {
    ChatMessage {
        role: "assistant".into(),
        content: text.into(),
        tool_calls: Some(
            ids.iter()
                .map(|id| ChatToolCall {
                    id: (*id).into(),
                    name: "read".into(),
                    arguments: json!({"path": id}),
                })
                .collect(),
        ),
        ..Default::default()
    }
}

fn result(id: &str) -> ChatMessage {
    ChatMessage {
        role: "tool".into(),
        content: format!("result {id}"),
        tool_call_id: Some(id.into()),
        ..Default::default()
    }
}

/// Decode one reply the way the engine does and bind its calls to `ids`.
fn receive(client: &ProviderClient, frames: &[Value], ids: &[&str]) -> Vec<ProviderEvent> {
    let mut decoder = GeminiSseDecoder {
        turn: Some(client.turn_reasoning.clone()),
        ..Default::default()
    };
    let mut events = Vec::new();
    for frame in frames {
        let frame = format!("data: {frame}\n\n");
        // Split anywhere: a network chunk is not an event.
        for chunk in frame.as_bytes().chunks(7) {
            events.extend(decoder.feed(chunk).unwrap());
        }
    }
    bind(client, &events, ids);
    events
}

fn bind(client: &ProviderClient, events: &[ProviderEvent], ids: &[&str]) {
    let calls: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::ToolCall(call) => Some(call.clone()),
            _ => None,
        })
        .zip(ids)
        .map(|(call, id)| ToolCall {
            provider_id: Some(call.id.clone()),
            id: (*id).to_owned(),
            ..call
        })
        .collect();
    client.turn_reasoning.bind(NEON, &calls);
}

fn parts(parts: Value) -> Value {
    json!({"candidates": [{"content": {"role": "model", "parts": parts}}]})
}

fn stop() -> Value {
    json!({"candidates": [{"finishReason": "STOP"}]})
}

fn call(id: Option<&str>, path: &str, signature: Option<&str>) -> Value {
    let mut part = json!({"functionCall": {"name": "read", "args": {"path": path}}});
    if let Some(id) = id {
        part["functionCall"]["id"] = json!(id);
    }
    if let Some(signature) = signature {
        part["thoughtSignature"] = json!(signature);
    }
    part
}

fn body(client: &ProviderClient, model: &str, options: &RequestOptions) -> Value {
    client.gemini_body(model, vec![], vec![], options).unwrap()
}

fn level(level: Level) -> RequestOptions {
    RequestOptions {
        reasoning: Some(ReasoningConfig::ChatLevel(level)),
        ..Default::default()
    }
}

#[test]
fn levels_follow_googles_table_by_exact_id() {
    for (id, default, levels) in [
        ("gemini-4-carbon", "medium", "low medium high"),
        ("gemini-4-neon", "high", "low medium high xhigh"),
        ("gemini-helium", "high", "minimal low medium high xhigh"),
        ("gemini-4-hydrogen", "high", "low medium high xhigh"),
        ("gemini-3.8-flash", "medium", "low medium high"),
        ("gemini-3.6-flash", "medium", "minimal low medium high"),
        (
            "gemini-3.5-flash-lite",
            "minimal",
            "minimal low medium high",
        ),
        ("gemini-3.1-pro-preview", "high", "low medium high"),
        (
            "gemini-3.1-flash-lite",
            "minimal",
            "minimal low medium high",
        ),
        ("gemini-nano-banana-3", "medium", "minimal medium high"),
        ("gemini-nano-banana-2.1", "medium", "minimal medium high"),
        ("gemini-3.1-flash-lite-image", "minimal", "minimal high"),
        ("gemini-3-flash-preview", "high", "minimal low medium high"),
        ("gemini-3-pro-preview", "high", "low high"),
        (
            "gemini-robotics-er-2-preview",
            "high",
            "minimal low medium high",
        ),
    ] {
        let control = documented_levels(id).unwrap();
        let names: Vec<_> = control.levels().iter().map(|level| level.name()).collect();
        assert_eq!(names.join(" "), levels, "{id}");
        assert_eq!(control.default_level().unwrap().name(), default, "{id}");
        assert_eq!(control.origin(), ReasoningOrigin::Verified);
    }
    for id in [
        "gemini-2.5-pro",
        "gemini-2.5-flash",
        "gemini-4-neon-2027",
        "gemini-4",
        "Gemini-4-neon",
        "models/gemini-4-neon",
    ] {
        assert!(documented_levels(id).is_none(), "{id}");
    }
    // The table belongs to the Gemini route, not to a model name elsewhere.
    let chat = ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::OpenAi);
    assert!(chat.chat_reasoning(NEON).is_none());
    assert!(client().chat_reasoning(NEON).is_some());
}

#[test]
fn an_unknown_model_gets_no_generation_config_at_all() {
    let plain = RequestOptions::default();
    assert_eq!(
        body(&client(), "gemini-2.5-pro", &plain),
        json!({"contents": []})
    );
    assert_eq!(
        body(&client(), NEON, &plain)["generationConfig"],
        json!({"thinkingConfig": {"includeThoughts": true}})
    );
    let limited = RequestOptions {
        max_output_tokens: Some(900),
        ..Default::default()
    };
    assert_eq!(
        body(&client(), "gemini-2.5-pro", &limited)["generationConfig"],
        json!({"maxOutputTokens": 900})
    );
}

#[test]
fn a_level_is_checked_against_the_list_and_never_sent_with_a_budget() {
    let config =
        |options: &RequestOptions| body(&client(), NEON, options)["generationConfig"].clone();
    assert_eq!(
        config(&level(Level::XHigh)),
        json!({"thinkingConfig": {"includeThoughts": true, "thinkingLevel": "xhigh"}})
    );
    let budget = RequestOptions {
        reasoning: Some(ReasoningConfig::BudgetTokens(2048)),
        ..Default::default()
    };
    assert_eq!(
        config(&budget),
        json!({"thinkingConfig": {"includeThoughts": true, "thinkingBudget": 2048}})
    );
    for (model, refused) in [
        (NEON, Level::Minimal),
        (NEON, Level::None),
        (NEON, Level::Max),
        ("gemini-3-pro-preview", Level::Medium),
        ("gemini-2.5-pro", Level::High),
    ] {
        assert!(
            client()
                .gemini_body(model, vec![], vec![], &level(refused))
                .is_err(),
            "{model} {refused:?}"
        );
    }
}

#[test]
fn the_persons_levels_win_over_the_table() {
    let own = |levels: &[Level]| {
        ReasoningControl::new(
            ReasoningField::ReasoningEffort,
            levels.iter().copied(),
            None,
            ReasoningOrigin::Manual,
        )
        .and_then(ReasoningControl::for_gemini)
    };
    let set = client().with_chat_reasoning(NEON, own(&[Level::Minimal, Level::Max]).unwrap());
    assert_eq!(
        set.chat_reasoning(NEON).unwrap().levels(),
        [Level::Minimal],
        "Google has no max"
    );
    assert_eq!(
        body(&set, NEON, &level(Level::Minimal))["generationConfig"]["thinkingConfig"]
            ["thinkingLevel"],
        "minimal"
    );
    assert!(set
        .gemini_body(NEON, vec![], vec![], &level(Level::High))
        .is_err());
    assert!(own(&[Level::None, Level::On]).is_none());
    // On an unlisted model the chosen level is the only thing sent.
    let set = client().with_chat_reasoning("new-model", own(&[Level::Low]).unwrap());
    assert_eq!(
        body(&set, "new-model", &level(Level::Low))["generationConfig"],
        json!({"thinkingConfig": {"thinkingLevel": "low"}})
    );
}

#[test]
fn a_disabled_or_unverified_control_cannot_request_google_thinking() {
    for control in [
        None,
        ReasoningControl::new(
            ReasoningField::ThinkingLevel,
            [Level::Low],
            None,
            ReasoningOrigin::Standard,
        ),
        ReasoningControl::new(
            ReasoningField::ReasoningEffort,
            [Level::Low],
            None,
            ReasoningOrigin::Manual,
        ),
    ] {
        let client = client().with_chat_reasoning(NEON, control);
        assert_eq!(
            body(&client, NEON, &RequestOptions::default()),
            json!({"contents":[]})
        );
        assert!(client
            .gemini_body(NEON, vec![], vec![], &level(Level::Low))
            .is_err());
        assert_eq!(
            body(&client, "gemini-helium", &RequestOptions::default())["generationConfig"]
                ["thinkingConfig"]["includeThoughts"],
            true
        );
    }
}

#[test]
fn tools_are_declared_with_json_schema() {
    let schema = json!({"type": "object", "properties": {"path": {"type": "string"}},
        "additionalProperties": false, "oneOf": [{"required": ["path"]}]});
    let options = RequestOptions {
        tools: vec![ToolSchema {
            name: "read".into(),
            description: "Read a file".into(),
            input_schema: schema.clone(),
        }],
        ..Default::default()
    };
    assert_eq!(
        body(&client(), NEON, &options)["tools"],
        json!([{"functionDeclarations": [{
            "name": "read", "description": "Read a file", "parametersJsonSchema": schema
        }]}])
    );
}

#[test]
fn every_part_of_a_streamed_reply_returns_unchanged() {
    let client = client();
    let received = [
        json!({"text": "Plan", "thought": true}),
        json!({"text": "Read"}),
        json!({"text": "ing."}),
        json!({"futureField": {"arbitrary": true}}),
        call(Some("g-1"), "a", Some("c2lnbmF0dXJlLW9uZQ==")),
        call(Some("g-2"), "b", None),
        json!({"text": "", "thoughtSignature": "c2lnbmF0dXJlLXR3bw=="}),
    ];
    let mut frames: Vec<_> = received.iter().map(|part| parts(json!([part]))).collect();
    frames.push(stop());
    let events = receive(&client, &frames, &["a", "b"]);
    // The empty signed part is kept, but it is nothing to show.
    let shown: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, ["Read", "ing."]);

    let mut history = vec![
        user("go"),
        reply("Reading.", &["a", "b"]),
        result("b"),
        result("a"),
    ];
    let expected = json!([
        {"role": "user", "parts": [{"text": "go"}]},
        {"role": "model", "parts": received},
        {"role": "user", "parts": [
            {"functionResponse": {"id": "g-1", "name": "read", "response": {"content": "result a"}}},
            {"functionResponse": {"id": "g-2", "name": "read", "response": {"content": "result b"}}},
        ]},
    ]);
    assert_eq!(
        json!(client.gemini_contents(NEON, &history, false).unwrap()),
        expected
    );
    // Later steps of the turn still return it.
    history.push(user("and then?"));
    let later = client.gemini_contents(NEON, &history, true).unwrap();
    assert_eq!(later[1], expected[1]);

    // A signature belongs to the text it came with. If the history now
    // says something else, only the public parts go back.
    let mut edited = history.clone();
    edited[1].content = "Shortened.".into();
    let edited = client.gemini_contents(NEON, &edited[..4], false).unwrap();
    let mut first = call(None, "a", None);
    first["thoughtSignature"] = json!(UNSIGNED);
    assert_eq!(
        edited[1]["parts"],
        json!([{"text": "Shortened."}, first, call(None, "b", None)])
    );

    // Another model, another turn or another account never sees any of it.
    let mut next = client.clone();
    next.begin_provider_turn(NEON, &history);
    for contents in [
        client.gemini_contents("gemini-helium", &history, false),
        next.gemini_contents(NEON, &history, false),
        client.child_client().gemini_contents(NEON, &history, false),
    ] {
        let wire = json!(contents.unwrap()).to_string();
        for private in ["c2lnbmF0dXJl", "Plan", "g-1"] {
            assert!(!wire.contains(private), "{private}");
        }
    }
}

#[test]
fn calls_without_an_id_get_a_local_one_that_stays_local() {
    let client = client();
    let frames = [
        parts(json!([
            call(None, "a", Some("c2lnbmF0dXJl")),
            call(None, "b", None)
        ])),
        stop(),
    ];
    let mut seen = std::collections::BTreeSet::new();
    let mut last = Vec::new();
    for step in [["a", "b"], ["c", "d"]] {
        last = receive(&client, &frames, &step);
        for event in &last {
            if let ProviderEvent::ToolCall(call) = event {
                assert!(!call.id.trim().is_empty() && seen.insert(call.id.clone()));
            }
        }
    }
    assert_eq!(seen.len(), 4, "{last:?}");
    let history = [
        user("go"),
        reply("", &["a", "b"]),
        result("a"),
        result("b"),
        reply("", &["c", "d"]),
        result("c"),
        result("d"),
    ];
    let contents = json!(client.gemini_contents(NEON, &history, false).unwrap());
    assert_eq!(contents.as_array().unwrap().len(), 5);
    assert_eq!(contents[1]["parts"][0]["thoughtSignature"], "c2lnbmF0dXJl");
    assert_eq!(contents[4]["parts"][1]["functionResponse"]["name"], "read");
    let wire = contents.to_string();
    assert!(!wire.contains("\"id\""), "{wire}");
    assert!(!wire.contains("local-"), "{wire}");
}

#[test]
fn unsigned_calls_use_the_documented_value_only_where_google_checks() {
    let history = [
        user("first"),
        reply("", &["old"]),
        result("old"),
        user("second"),
        reply("", &["a", "b"]),
        result("a"),
        result("b"),
        reply("", &["c"]),
        result("c"),
    ];
    let marked = |model: &str, history: &[ChatMessage]| -> Vec<Value> {
        let contents = client().gemini_contents(model, history, false).unwrap();
        contents
            .iter()
            .flat_map(|content| content["parts"].as_array().unwrap())
            .filter(|part| part.get("thoughtSignature").is_some())
            .inspect(|part| assert_eq!(part["thoughtSignature"], UNSIGNED))
            .map(|part| part["functionCall"]["args"]["path"].clone())
            .collect()
    };
    // The first call of each step of the running turn, nothing older.
    assert_eq!(marked(NEON, &history), ["a", "c"]);
    // Not even that once a newer message starts a turn.
    let mut later = history.to_vec();
    later.push(user("third"));
    assert!(marked(NEON, &later).is_empty());
    for unknown in ["gemini-2.5-pro", "gemini-5-preview", "fixture-model"] {
        assert!(marked(unknown, &history).is_empty(), "{unknown}");
    }
}

#[test]
fn a_failed_call_is_told_apart_and_results_stay_in_one_content() {
    let client = client();
    client.note_tool_status("a", ToolStatus::Succeeded);
    client.note_tool_status("b", ToolStatus::Failed);
    client.note_tool_status("c", ToolStatus::NotExecuted);
    let history = [
        reply("", &["a", "b", "c"]),
        result("c"),
        result("a"),
        result("b"),
    ];
    let contents = client.gemini_contents("m", &history, false).unwrap();
    assert_eq!(contents.len(), 2);
    let responses: Vec<_> = contents[1]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["functionResponse"]["response"].clone())
        .collect();
    assert_eq!(
        responses,
        [
            json!({"content": "result a"}),
            json!({"error": "result b"}),
            json!({"error": "result c"})
        ]
    );
    // A batch with a missing receipt still names the function.
    let contents = client
        .gemini_contents(
            "m",
            &[reply("", &["a", "b", "c"]), result("a"), result("b")],
            false,
        )
        .unwrap();
    assert_eq!(contents.len(), 2);
    assert_eq!(contents[1]["parts"][1]["functionResponse"]["name"], "read");
}

#[test]
fn mismatched_results_cannot_be_reassigned_by_position() {
    let client = client();
    let calls = reply("", &["a", "b"]);
    let mut renamed = result("a");
    renamed.tool_name = Some("write".into());
    for history in [
        vec![calls.clone(), result("b"), result("b")],
        vec![calls.clone(), result("a"), result("x")],
        vec![calls.clone(), result("b")],
        vec![calls.clone(), renamed, result("b")],
        vec![calls.clone(), result("a"), result("b"), result("a")],
        vec![calls, user("later"), result("a")],
        vec![result("a")],
    ] {
        for projected in [false, true] {
            assert!(matches!(
                client.gemini_contents(NEON, &history, projected),
                Err(ProviderError::Configuration(_))
            ));
        }
    }
}

#[test]
fn usage_counts_thinking_as_output() {
    let usage = |raw: Value| {
        let frame = json!({"usageMetadata": raw});
        match receive(&client(), &[frame], &[]).remove(0) {
            ProviderEvent::Usage(usage) => usage.completion_tokens,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        usage(json!({"candidatesTokenCount": 5, "thoughtsTokenCount": 40})),
        Some(45)
    );
    assert_eq!(usage(json!({"thoughtsTokenCount": 40})), Some(40));
    assert_eq!(usage(json!({"candidatesTokenCount": 5})), Some(5));
    assert_eq!(usage(json!({"promptTokenCount": 5})), None);
}

#[test]
fn errors_about_thinking_are_plain_and_never_quote_it() {
    let client = client();
    let signature = "c2lnbmF0dXJlLXRoYXQtbXVzdC1ub3QtbGVhaw==";
    receive(
        &client,
        &[parts(json!([call(None, "a", Some(signature))])), stop()],
        &["a"],
    );
    let turn = Some(&client.turn_reasoning);
    for message in [
        format!("Function call is missing a thought_signature in part {signature}"),
        "Thought signature is not valid.".to_owned(),
    ] {
        let shown = stream_error(turn, &message);
        assert!(
            shown.starts_with("Google refused the saved thinking"),
            "{shown}"
        );
    }
    for message in [
        "Thinking level MINIMAL is not supported for this model.",
        "Unknown name \"thinkingConfig\"",
    ] {
        assert!(stream_error(turn, message).contains("reasoning setting"));
    }
    let echoed = stream_error(turn, &format!("Bad part {signature}"));
    assert!(!echoed.contains("c2lnbmF0"), "{echoed}");
    assert_eq!(
        stream_error(turn, "Quota is exhausted"),
        "Quota is exhausted"
    );
}

#[test]
fn signed_stream_ends_at_the_same_byte_for_every_network_split() {
    let client = client();
    let signature = "c2lnbmF0dXJlLTAx";
    let batch = json!([
        {"text":"Prévu 🦔","thought":true},
        {"text":"Après."},
        call(Some("one"), "a", Some(signature)),
        call(Some("two"), "b", None),
        {"text":"", "thoughtSignature":"c2lnbmF0dXJlLTAy"}
    ]);
    let prefix = format!(": ping\r\n\r\ndata: {}\r\n\r\n", parts(batch.clone()));
    let error = json!({"error":{"message":format!("Invalid part {signature}")}});
    for (terminal, success) in [(stop(), true), (error, false)] {
        let frame = format!("{prefix}data: {terminal}");
        let mut bytes = frame.as_bytes().to_vec();
        bytes.extend_from_slice(b"\r\n\r\ndata: \xff\n\n");
        for split in 0..=bytes.len() {
            let mut decoder = GeminiSseDecoder {
                turn: Some(client.turn_reasoning.clone()),
                ..Default::default()
            };
            let mut events = decoder.feed(&bytes[..split]).unwrap();
            events.extend(decoder.feed(&bytes[split..]).unwrap());
            events.extend(decoder.finish().unwrap());
            assert_eq!(decoder.terminal.unwrap().is_ok(), success, "split {split}");
            assert!(matches!(&events[..2], [
                ProviderEvent::Thinking { text, summary: true, .. }, ProviderEvent::Text(answer)
            ] if text == "Prévu 🦔" && answer == "Après."));
            if success {
                assert!(matches!(&events[2..], [
                    ProviderEvent::ToolCall(a), ProviderEvent::ToolCall(b),
                    ProviderEvent::FinishMetadata(_), ProviderEvent::Finish(FinishReason::ToolCalls)
                ] if a.id == "one" && b.id == "two"));
                bind(&client, &events, &["a", "b"]);
                let history = [reply("Après.", &["a", "b"]), result("b"), result("a")];
                let contents = client.gemini_contents(NEON, &history, true).unwrap();
                assert_eq!(contents[0]["parts"], batch, "split {split}");
            } else {
                assert!(matches!(&events[2..], [ProviderEvent::Error(_)]));
            }
            assert!(!format!("{events:?}").contains(signature));
        }
        // A complete last data line may end without a separator. No
        // shorter prefix may release a call, even on a split UTF-8 scalar.
        for end in 0..=frame.len() {
            let mut decoder = GeminiSseDecoder::default();
            let mut events = decoder.feed(&frame.as_bytes()[..end]).unwrap();
            if let Ok(last) = decoder.finish() {
                events.extend(last);
            } else {
                assert!(!frame.is_char_boundary(end));
            }
            let released = events
                .iter()
                .any(|e| matches!(e, ProviderEvent::ToolCall(_)));
            assert_eq!(released, success && end == frame.len(), "EOF {end}");
        }
    }
}

#[test]
fn malformed_utf8_keeps_earlier_observations_but_no_call_at_any_split() {
    let mut frame = parts(json!([
        {"text":"Début 🦔"},
        call(Some("one"), "a", Some("c2lnbmF0dXJl"))
    ]));
    frame["usageMetadata"] = json!({"promptTokenCount":3,"candidatesTokenCount":5});
    let mut bytes = format!("data: {frame}\r\n\r\n").into_bytes();
    bytes.extend_from_slice(b"data: broken \xff\r\n\r\n");
    bytes.extend_from_slice(format!("data: {}\n\n", stop()).as_bytes());
    let mut first_error = None;
    for split in 0..=bytes.len() {
        let mut decoder = GeminiSseDecoder::default();
        let mut events = decoder.feed(&bytes[..split]).unwrap();
        events.extend(decoder.feed(&bytes[split..]).unwrap());
        events.extend(decoder.finish().unwrap());
        assert!(
            matches!(&events[..], [
            ProviderEvent::Text(text), ProviderEvent::Usage(usage)
        ] if text == "Début 🦔" && usage.prompt_tokens == Some(3)
            && usage.completion_tokens == Some(5)),
            "split {split}"
        );
        assert!(decoder.pending_tools.is_empty());
        let Some(Err(ProviderError::Protocol(error))) = decoder.terminal else {
            panic!("missing protocol error at split {split}");
        };
        assert_eq!(first_error.get_or_insert_with(|| error.clone()), &error);
    }
}

#[test]
fn pending_signatures_are_private_before_binding() {
    let signature = "c2lnbmF0dXJlLUZJUlNU";
    let events = receive(
        &client(),
        &[
            parts(json!([call(Some("g"), "a", Some(signature))])),
            json!({"usageMetadata":{"thoughtSignature":signature}}),
            json!({"error":{"message":format!("bad data {signature}")}}),
            stop(),
        ],
        &["a"],
    );
    assert!(matches!(
        &events[..],
        [ProviderEvent::Usage(_), ProviderEvent::Error(_)]
    ));
    assert!(!format!("{events:?}").contains(signature));
}

#[test]
fn incomplete_finish_fields_leave_calls_pending_until_stop() {
    let first = parts(json!([call(Some("one"), "a", Some("c2lnbmF0dXJl"))]));
    let mut decoder = GeminiSseDecoder::default();
    for frame in [
        first,
        json!({"candidates":[{"finishReason":""}]}),
        json!({"candidates":[{"finishReason":"FINISH_REASON_UNSPECIFIED"}]}),
    ] {
        assert!(decoder
            .feed(format!("data: {frame}\n\n").as_bytes())
            .unwrap()
            .is_empty());
        assert!(decoder.terminal.is_none());
    }
    let events = decoder
        .feed(format!("data: {}\n\n", stop()).as_bytes())
        .unwrap();
    assert!(matches!(events[0], ProviderEvent::ToolCall(_)));
}

#[test]
fn a_gateway_can_write_null_for_every_absent_field() {
    let client = client();
    let events = receive(
        &client,
        &[
            json!({"error":null,"promptFeedback":null,"usageMetadata":null,"candidates":[{
                "finishReason":null,
                "content":{"role":"model","parts":[
                    {"text":"Hi","thought":null,"thoughtSignature":null,"functionCall":null}]}}]}),
            json!({"candidates":[{"content":null,"finishReason":null}]}),
            parts(json!([{"text":null,"functionCall":
                {"id":null,"name":"read","args":{"path":"a","limit":null}}}])),
            json!({"candidates":[{"content":{"parts":null},"finishReason":"STOP"}]}),
        ],
        &["a"],
    );
    assert!(matches!(&events[0], ProviderEvent::Text(text) if text == "Hi"));
    let ProviderEvent::ToolCall(call) = &events[1] else {
        panic!("missing call: {events:?}");
    };
    assert_eq!(call.arguments, json!({"path":"a","limit":null}));
    assert!(matches!(
        events.last(),
        Some(ProviderEvent::Finish(FinishReason::ToolCalls))
    ));
}

#[test]
fn a_rate_limit_waits_as_long_as_google_asks_but_not_for_a_daily_quota() {
    let error = |quota: &str, delay: &str| {
        json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[
            {"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":quota}]},
            {"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":delay}]}})
    };
    let minute = "GenerateRequestsPerMinutePerProjectPerModel";
    let day = "GenerateRequestsPerDayPerProjectPerModel";
    for (body, expected) in [
        (error(minute, "7.5s"), Some(Duration::from_millis(7_500))),
        (error("", "3s"), Some(Duration::from_secs(3))),
        (error(day, "3s"), None),
        (error(minute, "soon"), None),
        (error(minute, "-1s"), None),
        (error(minute, "NaNs"), None),
        (json!({"error":{"code":429}}), None),
    ] {
        assert_eq!(retry_info(&body), expected.map(RetryAfter::Wait), "{body}");
    }
}

#[tokio::test]
async fn a_rate_limit_without_a_header_keeps_the_delay_from_its_details() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for (header, expected) in [("", 4), ("Retry-After: 9\r\n", 9)] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let body = json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED",
            "details":[{"retryDelay":"4s"}]}})
        .to_string();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 16_384]).await.unwrap();
            let reply = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\n{header}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        });
        let client = ProviderClient::with_protocol(url, "", ProviderProtocol::Gemini);
        let Err(error) = client
            .stream_gemini(NEON.into(), vec![user("hi")], &RequestOptions::default())
            .await
        else {
            panic!("the request must be refused");
        };
        assert_eq!(
            error.retry_after(),
            Some(RetryAfter::Wait(Duration::from_secs(expected)))
        );
        server.await.unwrap();
    }
}

#[test]
fn a_damaged_batch_cannot_commit_its_valid_prefix() {
    let prefix = parts(json!([call(Some("one"), "a", Some("c2lnbmF0dXJl"))]));
    for damage in [
        "{\"error\":".into(),
        "[{\"error\":".into(),
        parts(json!([{"text":false}])).to_string(),
        parts(json!([{"text":"private", "thought":"true"}])).to_string(),
        parts(json!([{"thoughtSignature":42}])).to_string(),
        parts(json!([{"functionCall":{"id":false,"name":"read"}}])).to_string(),
        parts(json!([{"functionCall":{"args":[],"name":"read"}}])).to_string(),
        parts(json!([{"functionCall":{}}])).to_string(),
        json!({"candidates":[{"content":{"parts":{"functionCall":{"name":"read"}}},
            "finishReason":"STOP"}]})
        .to_string(),
        parts(json!([null])).to_string(),
        json!({"candidates":[{"content":false,"finishReason":"STOP"}]}).to_string(),
        json!({"candidates":[{"finishReason":1}]}).to_string(),
        json!({"candidates":[null]}).to_string(),
        json!({"candidates":{}}).to_string(),
        json!([{"error":{}}]).to_string(),
    ] {
        let mut decoder = GeminiSseDecoder::default();
        let raw = format!("data: {prefix}\n\ndata: {damage}\n\ndata: {}\n\n", stop());
        assert!(decoder.feed(raw.as_bytes()).unwrap().is_empty());
        assert!(matches!(
            decoder.terminal,
            Some(Err(ProviderError::Protocol(_)))
        ));
        assert!(decoder.pending_tools.is_empty());
    }
}

#[test]
fn a_reply_cut_while_thinking_leaves_no_call_and_nothing_to_return() {
    let client = client();
    let cut = json!({"candidates": [{"finishReason": "MAX_TOKENS"}]});
    let events = receive(
        &client,
        &[
            parts(json!([call(Some("g"), "a", Some("c2lnbmF0dXJl"))])),
            cut,
        ],
        &["a"],
    );
    assert!(!events
        .iter()
        .any(|e| matches!(e, ProviderEvent::ToolCall(_))));
    assert!(events
        .iter()
        .any(|e| matches!(e, ProviderEvent::Finish(FinishReason::Length))));
    assert!(!client.turn_reasoning.has_batches());
}

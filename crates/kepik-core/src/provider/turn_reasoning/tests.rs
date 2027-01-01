use super::*;

fn call(id: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "read".into(),
        arguments: json!({}),
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: Some(id.into()),
    }
}

fn sent(id: &str) -> ChatToolCall {
    ChatToolCall {
        id: id.into(),
        name: "read".into(),
        arguments: json!({}),
    }
}

fn text(value: &str) -> Kept {
    Kept::Chat {
        field: Some(("reasoning_content", json!(value))),
        extra: vec![None],
    }
}

#[test]
fn reasoning_belongs_to_one_model_and_one_complete_batch() {
    let turn = TurnReasoning::default();
    turn.record(
        Kept::Chat {
            field: Some(("reasoning", json!("why"))),
            extra: vec![None, None],
        },
        &[call("a"), call("b")],
    );
    turn.bind("m", &[call("a"), call("b")]);
    assert!(turn.of("m", &[sent("a"), sent("b")]).is_some());
    assert!(turn.of("other", &[sent("a"), sent("b")]).is_none());
    assert!(turn.of("m", &[sent("a")]).is_none());
    assert!(turn.of("m", &[sent("a"), sent("c")]).is_none());
    // Nothing is left over for the next batch.
    turn.bind("m", &[call("c")]);
    assert!(turn.of("m", &[sent("c")]).is_none());
    // A failed attempt and a reply with another number of calls leave none.
    turn.record(text("stale"), &[call("d")]);
    turn.clear_pending();
    turn.bind("m", &[call("d")]);
    turn.record(text("one call"), &[call("e"), call("f")]);
    turn.bind("m", &[call("e"), call("f")]);
    assert!(turn.of("m", &[sent("d")]).is_none());
    assert!(turn.of("m", &[sent("e"), sent("f")]).is_none());
    turn.record(text("different wire id"), &[call("old")]);
    turn.bind("m", &[call("new")]);
    assert!(turn.of("m", &[sent("new")]).is_none());
}

#[test]
fn a_turn_returns_all_of_its_reasoning_or_none() {
    let turn = TurnReasoning::default();
    turn.record(text("small"), &[call("a")]);
    turn.bind("m", &[call("a")]);
    let bytes = |model: &str, messages: &[ChatMessage], refused: &[&str]| -> usize {
        let sizes = turn.sizes(model, messages, refused);
        sizes.into_iter().map(|(_, size)| size).sum()
    };
    let message = |id| ChatMessage {
        role: "assistant".into(),
        tool_calls: Some(vec![sent(id)]),
        ..Default::default()
    };
    let result = ChatMessage {
        role: "tool".into(),
        tool_call_id: Some("a".into()),
        ..Default::default()
    };
    assert_eq!(
        bytes("m", &[message("a"), result.clone(), message("z")], &[]),
        "reasoning_content".len() + "\"small\"".len()
    );
    assert_eq!(
        bytes("m", &[message("a"), result.clone()], &["reasoning_content"]),
        0
    );
    assert_eq!(bytes("other", &[message("a"), result.clone()], &[]), 0);
    assert_eq!(bytes("m", &[message("a")], &[]), 0);
    let mut changed = message("a");
    changed.role = "user".into();
    assert_eq!(bytes("m", &[changed, result.clone()], &[]), 0);
    let mut changed = message("a");
    changed.tool_calls.as_mut().unwrap()[0].name = "write".into();
    assert_eq!(bytes("m", &[changed, result.clone()], &[]), 0);
    // The journal masks what looks like a credential. It is the same call.
    let mut masked = message("a");
    masked.tool_calls.as_mut().unwrap()[0].arguments = json!({"content":"token = [redacted]"});
    assert!(bytes("m", &[masked, result.clone()], &[]) > 0);
    assert_eq!(
        bytes(
            "m",
            &[message("a"), result.clone(), message("a"), result],
            &[]
        ),
        0
    );
    turn.record(text(&"x".repeat(MAX_TURN_BYTES)), &[call("b")]);
    turn.bind("m", &[call("b")]);
    turn.record(text("later"), &[call("c")]);
    turn.bind("m", &[call("c")]);
    for id in ["a", "b", "c"] {
        assert!(turn.of("m", &[sent(id)]).is_none(), "{id}");
    }
}

#[test]
fn streamed_fragments_are_rebuilt_exactly() {
    let field = |c: &mut ReasoningCollector| match c.finish(&[0]) {
        Kept::Chat { field, .. } => field,
        other => panic!("{other:?}"),
    };
    let mut c = ReasoningCollector::default();
    c.text("reasoning_content", "a ");
    c.text("reasoning", "duplicate");
    c.text("reasoning_content", "b");
    assert_eq!(field(&mut c), Some(("reasoning_content", json!("a b"))));

    // The structured items win over the plain text sent beside them.
    c.text("reasoning", "ab");
    c.details(&[
        json!({"type":"reasoning.text","index":0,"text":"a","signature":null}),
        json!({"type":"reasoning.encrypted","index":1,"data":"x","id":"r1"}),
    ]);
    c.details(&[json!({"type":"reasoning.text","index":0,"text":"b","signature":"s"})]);
    assert_eq!(
        field(&mut c),
        Some((
            DETAILS,
            json!([
                {"type":"reasoning.text","index":0,"text":"ab","signature":"s"},
                {"type":"reasoning.encrypted","index":1,"data":"x","id":"r1"}
            ])
        ))
    );
    // Without an index two entries are never merged.
    c.details(&[json!({"type":"summary","summary":"1"})]);
    c.details(&[json!({"type":"summary","summary":"2"})]);
    assert_eq!(field(&mut c).unwrap().1.as_array().unwrap().len(), 2);

    c.text("reasoning_content", "ab");
    for (thinking, signature) in [("a", Value::Null), ("b", json!("")), ("", json!("s1"))] {
        c.blocks(&[json!({"type":"thinking","thinking":thinking,"signature":signature})]);
    }
    c.blocks(&[json!({"type":"redacted_thinking","data":"d"})]);
    c.blocks(&[json!({"type":"thinking","thinking":"c","signature":"s2"})]);
    assert_eq!(
        field(&mut c),
        Some((
            BLOCKS,
            json!([
                {"type":"thinking","thinking":"ab","signature":"s1"},
                {"type":"redacted_thinking","data":"d"},
                {"type":"thinking","thinking":"c","signature":"s2"}
            ])
        ))
    );
    // An unsigned block would be refused. The plain text still helps.
    c.text("reasoning_content", "a");
    c.blocks(&[json!({"type":"thinking","thinking":"a"})]);
    assert_eq!(field(&mut c), Some(("reasoning_content", json!("a"))));

    let part = |t: &str| json!({"type":"thinking","thinking":[{"type":"text","text":t}]});
    assert_eq!(c.chunk(&part("a")), "a");
    assert_eq!(c.chunk(&part("b")), "b");
    assert_eq!(field(&mut c), Some((CONTENT, json!([part("ab")]))));
    assert_eq!(field(&mut c), None);
}

#[test]
fn chat_messages_carry_the_field_the_service_used() {
    let base = json!({"role":"assistant","content":"hi","tool_calls":[{"id":"a"},{"id":"b"}]});
    let mut message = base.clone();
    let signature = json!({"google":{"thought_signature":"sig"}});
    Kept::Chat {
        field: Some((DETAILS, json!([{"type":"summary"}]))),
        extra: vec![None, Some(signature.clone())],
    }
    .attach(&mut message);
    assert_eq!(message[DETAILS], json!([{"type":"summary"}]));
    assert!(message["tool_calls"][0].get("extra_content").is_none());
    assert_eq!(message["tool_calls"][1]["extra_content"], signature);

    let mut message = base.clone();
    Kept::Chat {
        field: Some((CONTENT, json!([{"type":"thinking","thinking":[]}]))),
        extra: vec![None, None],
    }
    .attach(&mut message);
    assert_eq!(
        message["content"],
        json!([{"type":"thinking","thinking":[]},{"type":"text","text":"hi"}])
    );
    let mut messages = [message];
    Habit::Refuses(CONTENT).apply(&mut messages);
    assert_eq!(messages[0], base);
}

#[test]
fn anthropic_blocks_keep_their_place_or_stay_out() {
    let mut c = BlockCollector::default();
    c.start(0, &json!({"type":"thinking","thinking":"","signature":""}));
    c.delta(0, &json!({"type":"thinking_delta","thinking":"plan"}));
    c.delta(0, &json!({"type":"signature_delta","signature":"s1"}));
    c.start(1, &json!({"type":"text","text":""}));
    c.delta(1, &json!({"type":"text_delta","text":"Reading"}));
    c.start(2, &json!({"type":"redacted_thinking","data":"d"}));
    c.start(
        3,
        &json!({"type":"tool_use","id":"wire","name":"read","input":{}}),
    );
    c.start(4, &json!({"type":"text","text":""}));
    c.start(5, &json!({"type":"server_tool_use"}));
    let kept = c.finish();
    let calls = [json!({"type":"tool_use","id":"ours"})];
    assert_eq!(
        kept.interleave("Reading", &calls).unwrap(),
        [
            json!({"type":"thinking","thinking":"plan","signature":"s1"}),
            json!({"type":"text","text":"Reading"}),
            json!({"type":"redacted_thinking","data":"d"}),
            calls[0].clone(),
        ]
    );
    // Shortened history or another number of calls: none, never a part.
    assert!(kept.interleave("Read", &calls).is_none());
    assert!(kept.interleave("Reading", &[]).is_none());
    // No thinking, nothing to keep.
    c.start(0, &json!({"type":"tool_use"}));
    assert!(c.finish().is_empty());
}

#[test]
fn a_service_error_teaches_only_what_it_names() {
    let with = json!({"role":"assistant","content":"","reasoning_content":"r"});
    let without = json!({"role":"assistant","content":""});
    let learn = |messages: &[Value], error: Value| {
        Habit::from_error(messages, error.to_string().as_bytes())
    };
    let refuses = Some(Habit::Refuses("reasoning_content"));
    for error in [
        json!({"error":{"message":"Extra inputs are not permitted","param":"messages[1].reasoning_content"}}),
        json!({"detail":[{"loc":["body","messages",1,"reasoning_content"],"msg":"extra"}]}),
        json!({"message":"Unknown field `reasoning_content`"}),
        json!({"error":"property 'reasoning_content' is unsupported"}),
    ] {
        assert_eq!(
            learn(std::slice::from_ref(&with), error.clone()),
            refuses,
            "{error}"
        );
        // It cannot be about a field that was not sent.
        assert_eq!(learn(std::slice::from_ref(&without), error), None);
    }
    for error in [
        json!({"error":{"message":"reasoning_content_v2 is unknown"}}),
        json!({"error":{"message":"context length exceeded"}}),
        json!({"error":{"message":"bad","param":"reasoning_effort"}}),
        json!("reasoning_content"),
    ] {
        assert_eq!(learn(std::slice::from_ref(&with), error), None);
    }
    assert_eq!(
        Habit::from_error(std::slice::from_ref(&with), b"reasoning_content"),
        None
    );

    let missing = json!({"error":{"message":
        "The `reasoning_content` in the thinking mode must be passed back to the API."}});
    let demands = Habit::Demands("reasoning_content");
    let mut messages = [json!({"role":"user","content":"q"}), without, with.clone()];
    assert_eq!(learn(&messages, missing), Some(demands));
    demands.apply(&mut messages);
    assert_eq!(messages[1]["reasoning_content"], "");
    assert_eq!(messages[2], with);
    assert!(messages[0].get("reasoning_content").is_none());
}

#[test]
fn a_lesson_stays_with_its_route() {
    let known = LearnedReasoning::default();
    known.insert("route", Habit::Refuses("reasoning"));
    let message = json!({"role":"assistant","reasoning":"r"});
    let mut here = [message.clone()];
    let mut elsewhere = [message.clone()];
    known.clone().apply("route", &mut here);
    known.apply("other", &mut elsewhere);
    assert_eq!(here[0], json!({"role":"assistant"}));
    assert_eq!(elsewhere[0], message);
    known.insert("route", Habit::Demands("reasoning"));
    known.apply("route", &mut elsewhere);
    assert_eq!(elsewhere[0], message);
}

#[test]
fn malformed_sequences_never_produce_a_partial_signed_chain() {
    let mut c = ReasoningCollector::default();
    for bad in [
        Value::Null,
        json!({"type":"unsupported","text":"hidden"}),
        json!({"type":"reasoning.text","id":"changed","index":0,"text":"b"}),
    ] {
        c.details(&[
            json!({"type":"reasoning.text","id":"first","index":0,"text":"a"}),
            bad,
        ]);
        assert!(c.finish(&[0]).is_empty());
    }
    let signed = json!({"type":"thinking","signature":"sig","thinking":""});
    let unsigned = json!({"type":"thinking","thinking":"no","data":"invalid"});
    c.blocks(&[signed.clone(), unsigned.clone()]);
    assert!(c.finish(&[0]).is_empty());
    let mut blocks = BlockCollector::default();
    blocks.start(0, &signed);
    blocks.start(1, &unsigned);
    blocks.start(2, &json!({"type":"tool_use"}));
    assert!(blocks.finish().is_empty());
    blocks.start(0, &signed);
    blocks.start(1, &json!({"type":"tool_use"}));
    assert!(
        !blocks.finish().is_empty(),
        "a signed empty summary is valid"
    );

    c.extra(
        1,
        &json!({"google":{"thought_signature":"sig","secret":"omit"},"unknown":"omit"}),
    );
    c.extra(2, &json!({"opaque":"unsupported"}));
    let mut message = json!({"tool_calls":[{},{}]});
    c.finish(&[2, 1]).attach(&mut message);
    assert_eq!(
        message,
        json!({"tool_calls":[{},{"extra_content":{"google":{"thought_signature":"sig"}}}]})
    );
}

#[test]
fn protected_blocks_stay_private_even_in_mixed_frames() {
    assert!(!super::super::looks_like_html(
        r#"data: {"delta":{"reasoning":"<title>private</title>"}}"#
    ));
    assert!(super::super::looks_like_html(
        "  <html><title>Proxy error</title>"
    ));
    let mut decoder = super::super::AnthropicSseDecoder::default();
    let mut events = Vec::new();
    for frame in [
        json!({"type":"content_block_start","index":0,"content_block":{"type":"redacted_thinking","data":"hidden"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hidden"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hidden"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"signature_delta","signature":"hidden"}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","signature":"hidden"},"usage":{"output_tokens":5,"reasoning_details":[{"data":"hidden"}]}}),
    ] {
        decoder
            .consume_data(&frame.to_string(), &mut events)
            .unwrap();
    }
    assert!(!format!("{events:?}").contains("hidden"));
    assert!(format!("{events:?}").contains("end_turn"));
    assert!(format!("{events:?}").contains("output_tokens"));
    assert!(!events.is_empty());
}

fn exchange(client: &ProviderClient, id: &str, reasoning: &str) -> [ChatMessage; 2] {
    let reply = [call(id)];
    client.turn_reasoning.record(text(reasoning), &reply);
    client.turn_reasoning.bind("model", &reply);
    [
        ChatMessage {
            role: "assistant".into(),
            tool_calls: Some(vec![sent(id)]),
            ..Default::default()
        },
        ChatMessage {
            role: "tool".into(),
            tool_call_id: Some(id.into()),
            ..Default::default()
        },
    ]
}

#[test]
fn a_tight_request_loses_the_oldest_reasoning_first_and_for_good() {
    let client = ProviderClient::new("http://127.0.0.1:0", "synthetic");
    let mut history = Vec::new();
    for id in ["a", "b", "c", "d", "e"] {
        history.extend(exchange(&client, id, &"x".repeat(3_000)));
    }
    let returned = |history: &[ChatMessage]| -> Vec<String> {
        let kept = client.turn_reasoning.projected("model", history);
        kept.into_keys().collect()
    };
    let all = client.returned_tokens("model", &history);
    let one = all / 5;
    assert_eq!(client.fit_returned("model", &history, all), (all, 0));
    // Four would fit. Two leave room for the next steps.
    let (left, cut) = client.fit_returned("model", &history, all - one / 2);
    assert_eq!(cut, 3);
    assert_eq!(left, client.returned_tokens("model", &history));
    assert_eq!(returned(&history), ["d", "e"]);
    // More room later does not bring the old ones back.
    assert_eq!(client.fit_returned("model", &history, all).1, 0);
    assert_eq!(returned(&history), ["d", "e"]);
    // The latest one may use the whole room, unless it cannot fit at all.
    assert_eq!(client.fit_returned("model", &history, one + 1).1, 1);
    assert_eq!(returned(&history), ["e"]);
    assert_eq!(client.fit_returned("model", &history, 10), (0, 1));
    assert!(returned(&history).is_empty());
    history.extend(exchange(&client, "f", "short"));
    assert_eq!(returned(&history), ["f"]);
    assert_eq!(client.returned_tokens("other", &history), 0);
    client.turn_reasoning.stop();
    assert_eq!(client.returned_tokens("model", &history), 0);
}

#[test]
fn an_error_keeps_its_explanation_unless_it_repeats_reasoning() {
    let client = ProviderClient::new("http://127.0.0.1:0", "synthetic");
    let turn = &client.turn_reasoning;
    let thought = "First I compare \"both\" totals\nthen I open the ledger for March.";
    exchange(&client, "a", thought);
    let signed = Kept::Anthropic(vec![
        Some(json!({"type":"thinking","thinking":"","signature":"c2lnbmF0dXJl"})),
        None,
    ]);
    turn.record(signed, &[call("b")]);
    turn.bind("model", &[call("b")]);
    for plain in [
        "maximum context length is 131072 tokens",
        "model not enabled for this key",
        "The ledger for March is missing",
    ] {
        assert_eq!(diagnostic(Some(turn), plain), plain);
    }
    let quoted = json!({"input": thought}).to_string();
    for echo in [quoted.as_str(), "invalid signature c2lnbmF0dXJl"] {
        assert_eq!(diagnostic(Some(turn), echo), WITHHELD);
    }
}

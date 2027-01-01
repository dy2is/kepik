// F6a2 (provider projected layout) — included by `provider::tests`.
//
// The OFF/rollback shield test pins the legacy entrypoint's bytes; the ON-path
// tests prove the four projected serializers. The scenario is the SHARED
// fixture in `context_pipeline::fixture` (pins + history + tail + evidence),
// so the mapper golden and the wire goldens describe the same bytes.
//
// Loopback fixture only: every capture asserts the exact request body; no live
// endpoint is ever contacted. No `use super::*` here: `include!` pastes these
// items into `provider::tests`, whose own imports are already lexical scope.
use serde_json::json;
use crate::provider::tests::{
    call_fixture_chat, chat_body_fixture, fixture_client, ChatEntrypoint, TEST_PROTOCOLS,
};

/// The fixed-scenario messages as the LEGACY engine presents them (projection
/// roles, `system` harness blocks intact). The OFF layout must keep producing
/// today's bytes for this shape: no cache_control, no projected route.
pub(crate) fn legacy_off_messages() -> Vec<ChatMessage> {
    vec![
        ChatMessage { role: "system".into(), content: "[]".into(), ..Default::default() },
        ChatMessage { role: "system".into(), content: "You are kern".into(), ..Default::default() },
        ChatMessage { role: "system".into(), content: "<work-anchor version=\"7f1e\">first question</work-anchor>".into(), ..Default::default() },
        ChatMessage { role: "user".into(), content: "<pinned-facts>\n- [PIN note: p1] keep the anchor stable\n</pinned-facts>".into(), ..Default::default() },
        ChatMessage { role: "user".into(), content: "first question".into(), ..Default::default() },
        ChatMessage {
            role: "assistant".into(),
            content: String::new(),
            tool_calls: Some(vec![ChatToolCall {
                id: "call_9".into(),
                name: "read".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            }]),
            ..Default::default()
        },
        ChatMessage { role: "tool".into(), content: "1:10 fn main() {}".into(), tool_call_id: Some("call_9".into()), ..Default::default() },
        ChatMessage { role: "assistant".into(), content: "done".into(), ..Default::default() },
        ChatMessage { role: "user".into(), content: "second question".into(), ..Default::default() },
        ChatMessage { role: "user".into(), content: "<execution-evidence>\n- read a.rs: ok\n</execution-evidence>".into(), ..Default::default() },
        ChatMessage { role: "system".into(), content: "known:\n- tests pass".into(), ..Default::default() },
        ChatMessage { role: "user".into(), content: "<work-state>turn 42</work-state>".into(), ..Default::default() },
    ]
}

fn f6a2_goldens() -> Value {
    serde_json::from_str(include_str!(
        "../tests/fixtures/context-memory/f6_wire_goldens_v1/f6_wire_goldens.json"
    ))
    .expect("the f6 wire goldens parse")
}

/// Capture the body emitted by the PROJECTED serializer for one protocol. The
/// loopback fixture is the shared one; only the entrypoint differs.
async fn projected_body_fixture(
    protocol: ProviderProtocol,
) -> (String, tokio::task::JoinHandle<Value>) {
    chat_body_fixture(protocol, ChatEntrypoint::ProtocolOptions).await
}

async fn call_fixture_projected(
    client: &ProviderClient,
    protocol: ProviderProtocol,
    projected: &ProjectedRequest,
    options: &RequestOptions,
) -> Result<(), ProviderError> {
    let stream = client
        .stream_chat_projected(protocol, "fixture-model".into(), projected, options)
        .await?;
    let events = stream
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(events.last(), Some(&ProviderEvent::Done));
    Ok(())
}

#[test]
fn projected_scenario_roles_are_python_ir() {
    use crate::context_pipeline::fixture::scenario_projected;
    let projected = scenario_projected();
    // The genuine system prompt is HOISTED out of `messages`.
    assert_eq!(projected.system, "You are kern");
    let roles: Vec<&str> = projected
        .messages
        .iter()
        .map(|message| message.role.as_str())
        .collect();
    // tools-text system, anchor user, pins user, history user/assistant/tool/
    // assistant/user, evidence user, known system, work-state user.
    assert_eq!(
        roles,
        vec![
            "system", "user", "user", "user", "assistant", "tool", "assistant", "user", "user",
            "system", "user"
        ]
    );
    assert_eq!(projected.cache_breakpoints, vec![1, 7]);
}

#[tokio::test]
async fn projected_mapper_goldens_per_protocol() {
    // The mapper output is pinned; the four wire layouts are pinned below, and
    // this test gates the shared mapper bytes every route consumes.
    use crate::context_pipeline::fixture::scenario_projected;
    assert_eq!(
        serde_json::to_value(scenario_projected()).unwrap(),
        f6a2_goldens()["mapper"],
        "the projected mapper output diverged from the pinned golden"
    );
}

#[tokio::test]
async fn anthropic_projected_merges_user_blocks_and_tool_results() {
    use crate::context_pipeline::fixture::scenario_projected;
    let projected = scenario_projected();
    let (base, server) = projected_body_fixture(ProviderProtocol::Anthropic).await;
    let client = fixture_client(base, ProviderProtocol::Anthropic);
    call_fixture_projected(
        &client,
        ProviderProtocol::Anthropic,
        &projected,
        &RequestOptions::default(),
    )
    .await
    .unwrap();
    let body = server.await.unwrap();

    // The top-level `system` is an ARRAY holding the genuine prompt only.
    assert_eq!(
        body["system"],
        serde_json::json!([{
            "type": "text",
            "text": "You are kern",
            "cache_control": {"type": "ephemeral"}
        }]),
        "genuine system array"
    );
    // No `system` role message remains inside `messages`.
    for message in body["messages"].as_array().unwrap() {
        assert_ne!(message["role"], json!("system"), "system hoisted: {message:?}");
    }
    // The harness blocks ride `messages` as user text blocks at position.
    let texts: Vec<String> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| {
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|block| block["text"].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect();
    for prefix in ["<work-anchor", "<pinned-facts>", "<work-state>", "known:\n"] {
        assert!(
            texts.iter().any(|text| text.starts_with(prefix)),
            "expected a user text block starting {prefix:?}: {texts:?}"
        );
    }
    // Consecutive user blocks MERGE exactly like Python `_append_user`: the
    // tools-text, anchor, pins and first-question blocks land in ONE user
    // message, and the tail's second question + evidence + known + work-state
    // land in ONE user message. A tool_result forms its own user message (no
    // trailing user block to merge into after the assistant "done").
    let message0 = &body["messages"][0];
    assert_eq!(message0["role"], json!("user"));
    assert_eq!(
        message0["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["text"].as_str().unwrap_or_default())
            .collect::<Vec<_>>(),
        vec!["[]", "<work-anchor version=\"7f1e\">first question</work-anchor>",
             "<pinned-facts>\n- [PIN note: p1] keep the anchor stable\n</pinned-facts>",
             "first question"]
    );
    // The tool_result is its own user message (single block).
    let tool_msg = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message["role"] == json!("user")
                && message["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|block| block["type"] == "tool_result")
        })
        .expect("the tool result forms a user message");
    assert_eq!(tool_msg["content"].as_array().unwrap().len(), 1);
    // The trailing consecutive user blocks merge into ONE message whose LAST
    // block is the work-state (merge order preserved).
    let tail_msg = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(tail_msg["role"], json!("user"));
    let tail_texts: Vec<&str> = tail_msg["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| block["text"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        tail_texts,
        vec![
            "second question",
            "<execution-evidence>\n- read a.rs: ok\n</execution-evidence>",
            "known:\n- tests pass",
            "<work-state>turn 42</work-state>"
        ]
    );
    // The assistant tool_use rides ONE assistant message with the call.
    let assistant_call = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message["content"]
                .as_array()
                .unwrap()
                .iter()
                .any(|block| block["type"] == "tool_use" && block["id"] == "call_9")
        })
        .expect("call_9 rides an assistant message");
    assert_eq!(assistant_call["role"], json!("assistant"));
}

#[tokio::test]
async fn anthropic_cache_control_sits_on_system_and_mapped_seats() {
    use crate::context_pipeline::fixture::scenario_projected;
    let (base, server) = projected_body_fixture(ProviderProtocol::Anthropic).await;
    let client = fixture_client(base, ProviderProtocol::Anthropic);
    call_fixture_projected(
        &client,
        ProviderProtocol::Anthropic,
        &scenario_projected(),
        &RequestOptions::default(),
    )
    .await
    .unwrap();
    let body = server.await.unwrap();

    // System array breakpoint.
    assert_eq!(body["system"][0]["cache_control"]["type"], json!("ephemeral"));
    assert_eq!(body["system"].as_array().unwrap().len(), 1);

    // The volatile-tail seat is the last history message ("second question"),
    // which merged into the trailing user message. Its OWN contributed block —
    // not the evidence / known / work-state that follow it — carries the mark.
    let tail_msg = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(tail_msg["role"], json!("user"));
    let marked_tail: Vec<&Value> = tail_msg["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|block| block.get("cache_control").is_some())
        .collect();
    assert_eq!(marked_tail.len(), 1, "exactly one marked block on the tail seat: {body}");
    assert_eq!(marked_tail[0]["text"], json!("second question"), "{body}");
    // The volatile tail beyond the seat (evidence, known, work-state) is clean.
    for block in tail_msg["content"].as_array().unwrap()[1..].iter() {
        assert!(block.get("cache_control").is_none(), "tail beyond the seat stays clean: {body}");
    }

    // The static seat (the anchor) also carries a breakpoint.
    let anchor_marked = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .any(|block| {
            block.get("cache_control").is_some()
                && block["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("<work-anchor"))
        });
    assert!(anchor_marked, "the static seat (anchor) carries a breakpoint: {body}");

    // Total content breakpoints = 2 (system array + its own = 3 <= 4).
    let content_marks = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|block| block.get("cache_control").is_some())
        .count();
    assert_eq!(content_marks, 2, "two mapped seats: {body}");
}

#[tokio::test]
async fn gemini_projected_hoists_only_the_genuine_system_prompt() {
    use crate::context_pipeline::fixture::scenario_projected;
    let (base, server) = projected_body_fixture(ProviderProtocol::Gemini).await;
    let client = fixture_client(base, ProviderProtocol::Gemini);
    call_fixture_projected(
        &client,
        ProviderProtocol::Gemini,
        &scenario_projected(),
        &RequestOptions::default(),
    )
    .await
    .unwrap();
    let body = server.await.unwrap();

    // `systemInstruction` carries ONLY the genuine system prompt.
    assert_eq!(
        body["systemInstruction"],
        serde_json::json!({"parts": [{"text": "You are kern"}]})
    );
    // The harness blocks flow through `contents` at position as user parts;
    // the genuine system text is NOT in contents.
    let texts: Vec<(&str, &str)> = body["contents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|content| {
            (
                content["role"].as_str().unwrap_or_default(),
                content["parts"][0]["text"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    for prefix in ["<work-anchor", "known:\n", "<work-state>", "<pinned-facts>"] {
        assert!(
            texts.iter().any(|(role, text)| *role == "user" && text.starts_with(prefix)),
            "harness block {prefix:?} must ride contents as a user part: {texts:?}"
        );
    }
    assert!(
        !texts.iter().any(|(_, text)| *text == "You are kern"),
        "the genuine system never rides contents: {texts:?}"
    );
}

#[tokio::test]
async fn openai_projected_keeps_roles_at_position() {
    use crate::context_pipeline::fixture::scenario_projected;
    let (base, server) = projected_body_fixture(ProviderProtocol::OpenAi).await;
    let client = fixture_client(base, ProviderProtocol::OpenAi);
    call_fixture_projected(
        &client,
        ProviderProtocol::OpenAi,
        &scenario_projected(),
        &RequestOptions::default(),
    )
    .await
    .unwrap();
    let body = server.await.unwrap();

    let messages = body["messages"].as_array().unwrap();
    // Leading system message = the genuine prompt, then roles verbatim.
    assert_eq!(messages[0]["role"], json!("system"));
    assert_eq!(messages[0]["content"], json!("You are kern"));
    let roles: Vec<&str> = messages
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        vec![
            "system", "system", "user", "user", "user", "assistant", "tool", "assistant",
            "user", "user", "system", "user"
        ]
    );
    // No reordering: the anchor (user) sits after the tools-text system.
    assert_eq!(
        messages[2]["content"],
        json!("<work-anchor version=\"7f1e\">first question</work-anchor>")
    );
    // Tool id and typed tool_calls survive.
    assert_eq!(messages[6]["tool_call_id"], json!("call_9"));
    assert_eq!(messages[5]["tool_calls"][0]["id"], json!("call_9"));
    // No cache_control anywhere on this route.
    assert!(!serde_json::to_string(&body).unwrap().contains("cache_control"));
}

#[tokio::test]
async fn responses_projected_system_input_item_golden() {
    use crate::context_pipeline::fixture::scenario_projected;
    let (base, server) = projected_body_fixture(ProviderProtocol::OpenAiResponses).await;
    let client = fixture_client(base, ProviderProtocol::OpenAiResponses);
    call_fixture_projected(
        &client,
        ProviderProtocol::OpenAiResponses,
        &scenario_projected(),
        &RequestOptions::default(),
    )
    .await
    .unwrap();
    let body = server.await.unwrap();

    // No `instructions` field exists on this route (D19).
    assert!(body.get("instructions").is_none());
    let input = body["input"].as_array().unwrap();
    assert_eq!(input[0]["role"], json!("system"));
    assert_eq!(input[0]["content"][0]["type"], json!("input_text"));
    assert_eq!(input[0]["content"][0]["text"], json!("You are kern"));
    // A harness `system` block stays a system input item at position.
    let known = input
        .iter()
        .find(|item| {
            item["content"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|block| {
                    block["text"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("known:\n"))
                })
        })
        .expect("known block as an input item");
    assert_eq!(known["role"], json!("system"));
}

async fn assert_projected_options_refused_before_http(
    protocol: ProviderProtocol,
    options: RequestOptions,
) {
    use crate::context_pipeline::fixture::scenario_projected;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let client = fixture_client(base_url, protocol);
    let projected = scenario_projected();
    let result = timeout(
        Duration::from_secs(2),
        call_fixture_projected(&client, protocol, &projected, &options),
    )
    .await;
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
        "{protocol:?} attempted HTTP under a refused option"
    );
    let error = result
        .expect("option validation must finish before transport")
        .expect_err("unsupported options must be refused on the projected path");
    assert!(matches!(error, ProviderError::Configuration(_)), "{error:?}");
    assert_eq!(error.retry_class(), None);
}

#[tokio::test]
async fn projected_validation_matches_legacy_refusals() {
    // zero output budget refused on EVERY route (legacy parity).
    for protocol in TEST_PROTOCOLS {
        assert_projected_options_refused_before_http(
            protocol,
            RequestOptions {
                tools: Vec::new(),
                max_output_tokens: Some(0),
                reasoning: None,
            },
        )
        .await;
    }
    // Native tool schemas refused on Responses without a stateless history
    // (legacy parity).
    assert_projected_options_refused_before_http(
        ProviderProtocol::OpenAiResponses,
        RequestOptions {
            tools: vec![ToolSchema {
                name: "read_paths".into(),
                description: "Read paths".into(),
                input_schema: serde_json::json!({"type": "object", "properties": {}}),
            }],
            max_output_tokens: None,
            reasoning: None,
        },
    )
    .await;    // Staged media refused on the projected path BEFORE transport, exactly like
    // the legacy path (a hand-built request the mapper would never produce).
    use crate::context_pipeline::fixture::scenario_projected;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let mut projected = scenario_projected();
    projected.messages[0].media = Some(vec![MediaPart {
        media_type: "image/png".into(),
        data: "cG5n".into(),
    }]);
    for protocol in TEST_PROTOCOLS {
        let client = fixture_client(base_url.clone(), protocol);
        let error = timeout(
            Duration::from_secs(2),
            call_fixture_projected(&client, protocol, &projected, &RequestOptions::default()),
        )
        .await
        .expect("validation must finish before transport")
        .expect_err("staged media must be refused on the projected path");
        assert!(matches!(error, ProviderError::Configuration(_)), "{error:?}");
        assert_eq!(error.retry_class(), None);
    }
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
        "a staged media field reached HTTP on the projected path"
    );
}

#[tokio::test]
async fn legacy_layout_is_byte_identical_when_off() {
    // The OFF/rollback shield: the legacy entrypoint emits today's bytes for
    // the FULL scenario view for all four protocols. No system array, no
    // cache_control, no projected route. Pinned against every projected
    // increment in this slice.
    let golden = f6a2_goldens();
    let messages = legacy_off_messages();
    for protocol in TEST_PROTOCOLS {
        let (base, server) = chat_body_fixture(protocol, ChatEntrypoint::ProtocolOptions).await;
        let client = fixture_client(base, protocol);
        call_fixture_chat(
            &client,
            ChatEntrypoint::ProtocolOptions,
            protocol,
            messages.clone(),
            &RequestOptions::default(),
        )
        .await
        .unwrap();
        let body = server.await.unwrap();
        let key = match protocol {
            ProviderProtocol::OpenAi => "openai_chat_off",
            ProviderProtocol::OpenAiResponses => "responses_off",
            ProviderProtocol::Anthropic => "anthropic_off",
            ProviderProtocol::Gemini => "gemini_off",
        };
        let mut expected = golden["legacy_off"][key].clone();
        if protocol == ProviderProtocol::Gemini {
            // The golden predates tools on this route. Google wants the
            // declared function name on a result, and Kepik no longer sends
            // an output limit nobody asked for.
            assert_eq!(expected["generationConfig"]["maxOutputTokens"], 8192);
            expected.as_object_mut().unwrap().remove("generationConfig");
            let result = &mut expected["contents"][3]["parts"][0]["functionResponse"];
            assert_eq!(result["name"], "call_9");
            result["name"] = serde_json::json!("read");
        }
        assert_eq!(
            body, expected,
            "legacy OFF bytes drifted for {protocol:?}"
        );
        assert!(
            !serde_json::to_string(&body).unwrap().contains("cache_control"),
            "{protocol:?} legacy body must not carry cache_control: {body}"
        );
        if protocol == ProviderProtocol::Anthropic {
            assert!(
                body["system"].is_string(),
                "legacy Anthropic system is a joined string: {body}"
            );
        }
        if protocol == ProviderProtocol::Gemini {
            // Legacy hoists EVERY system message into `systemInstruction`.
            assert!(
                body["systemInstruction"]["parts"].as_array().unwrap().len() > 1,
                "legacy Gemini hoists every system message: {body}"
            );
        }
    }
}

/// C1 (review fix, F6a2x): an EMPTY-text tool result must reach a tool-result
/// block on ALL FOUR projected routes, not merely survive the mapper. The
/// realistic trigger is an empty-file `tool_read` (syscalls.py:735-737 ->
/// loop.py:1671): `content` is the empty string, and the oracle emits the
/// tool_result unconditionally (client.py:1140-1142, 1241-1256). Before the
/// fix the mapper dropped the message entirely, orphaning the preceding
/// `tool_use` and drawing a provider 400 once the route is wired.
#[tokio::test]
async fn empty_tool_result_survives_to_a_wire_block_on_every_projected_route() {
    use crate::context_pipeline::fixture::{scenario_stats, scenario_view};
    use crate::context_pipeline::map_projection;

    let mut view = scenario_view();
    // Index 6 is the tool result; make its content empty (empty-file read).
    view[6].text = String::new();
    let projected = map_projection(&view, &scenario_stats()).expect("empty tool result maps");

    for protocol in TEST_PROTOCOLS {
        let (base, server) = projected_body_fixture(protocol).await;
        let client = fixture_client(base, protocol);
        call_fixture_projected(&client, protocol, &projected, &RequestOptions::default())
            .await
            .unwrap_or_else(|error| panic!("{protocol:?} rejected the empty tool result: {error:?}"));
        let body = server.await.unwrap();
        let serialized = serde_json::to_string(&body).unwrap();
        match protocol {
            ProviderProtocol::Anthropic => {
                // The empty tool_result block reaches the wire inside a user
                // message, keyed by the tool_use id.
                assert!(
                    serialized.contains("\"type\":\"tool_result\"")
                        && serialized.contains("\"tool_use_id\":\"call_9\""),
                    "Anthropic must carry the empty tool_result block: {body}"
                );
            }
            ProviderProtocol::OpenAiResponses => {
                assert!(
                    serialized.contains("\"type\":\"function_call_output\"")
                        && serialized.contains("\"call_id\":\"call_9\""),
                    "Responses must carry the empty function_call_output: {body}"
                );
            }
            ProviderProtocol::Gemini => {
                assert!(
                    serialized.contains("\"functionResponse\""),
                    "Gemini must carry the empty functionResponse: {body}"
                );
            }
            ProviderProtocol::OpenAi => {
                // Chat passes the tool message through with its (empty) content
                // and the tool_call_id intact.
                assert!(
                    serialized.contains("\"role\":\"tool\"")
                        && serialized.contains("\"tool_call_id\":\"call_9\""),
                    "Chat must carry the empty tool message: {body}"
                );
            }
        }
    }
}

/// C3 (review fix, F6a2x): a projection message that still carries staged
/// media / reasoning must be REFUSED loudly on the projected path — before any
/// HTTP — rather than silently zeroed by the mapper. The mapper now carries
/// the fields through (`media_from_projection_value`), so
/// `validate_staged_message_fields` (provider.rs:2886-2908) is reachable for
/// real projection input and fires the same `Configuration` refusal the legacy
/// path uses. Before the fix the mapper zeroed the fields, making that refusal
/// unreachable and turning a detectable error into silent data loss.
#[tokio::test]
async fn projected_media_and_reasoning_are_refused_before_http() {
    use crate::context_pipeline::fixture::{scenario_stats, scenario_view};
    use crate::context_pipeline::map_projection;

    // Each staged field, on its own, must draw the loud refusal.
    type Stage = fn(&mut crate::memory::project_reader::ContextMessage);
    let staged: [(&str, Stage); 3] = [
        ("media", |message| {
            message.media =
                Some(serde_json::json!([{"type": "image", "mime": "image/png", "data": ""}]));
        }),
        ("reasoning", |message| {
            message.thinking = Some("prior reasoning".into());
        }),
        ("reasoning_signature", |message| {
            message.thinking_signature = Some("sig-abc".into());
        }),
    ];

    for (label, stage) in staged {
        let mut view = scenario_view();
        stage(&mut view[4]);
        let projected = map_projection(&view, &scenario_stats()).unwrap();
        for protocol in TEST_PROTOCOLS {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let client = fixture_client(base_url, protocol);
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                call_fixture_projected(&client, protocol, &projected, &RequestOptions::default()),
            )
            .await;
            assert!(
                matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                "{protocol:?} attempted HTTP with staged {label} present"
            );
            let error = result
                .expect("staged-field validation must finish before transport")
                .expect_err("staged {label} must be refused on the projected path");
            assert!(
                matches!(error, ProviderError::Configuration(_)),
                "{protocol:?} refused staged {label} with the wrong error: {error:?}"
            );
            assert_eq!(error.retry_class(), None);
        }
    }
}



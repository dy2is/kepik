use super::{
    validate_staged_message_fields, ChatMessage, MediaPart, ProviderClient, ProviderError,
    ReasoningConfig, ReasoningEffort, RequestOptions, ToolSchema,
};
use serde_json::{json, Value};

// Body-only prototype. No ProviderClient instance, endpoint, or transport.
// https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations
fn preview_body(
    model: &str,
    developer_instructions: &str,
    history: &[ChatMessage],
    options: &RequestOptions,
) -> Result<Value, ProviderError> {
    let refuse = |reason| ProviderError::Configuration(format!("ChatGPT plan preview: {reason}"));
    let RequestOptions {
        tools,
        max_output_tokens,
        reasoning,
    } = options;
    if max_output_tokens.is_some() {
        return Err(refuse("max_output_tokens is unsupported"));
    }
    if !tools.is_empty() {
        return Err(refuse("tools are disabled in this text-only prototype"));
    }
    if reasoning.is_some() {
        return Err(refuse(
            "reasoning controls are not qualified for this prototype",
        ));
    }
    validate_staged_message_fields(history)?;
    for message in history {
        let ChatMessage {
            role,
            content: _,
            tool_call_id,
            tool_name,
            tool_calls,
            // Refused by the shared staged-field validator above.
            media: _,
            reasoning: _,
            reasoning_signature: _,
        } = message;
        if role == "tool" || tool_calls.is_some() || tool_call_id.is_some() || tool_name.is_some() {
            return Err(refuse("tool history is unsupported"));
        }
        if !matches!(role.as_str(), "user" | "assistant") {
            return Err(refuse(
                "history must contain only user or assistant messages",
            ));
        }
    }

    // Keep trusted instructions separate; never promote arbitrary history roles.
    let mut messages = Vec::with_capacity(history.len() + 1);
    if !developer_instructions.is_empty() {
        messages.push(text("developer", developer_instructions));
    }
    messages.extend_from_slice(history);
    ProviderClient::openai_responses_body(model, &messages, options, true)
}

fn text(role: &str, content: &str) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: content.into(),
        ..Default::default()
    }
}

#[test]
fn preview_serializes_only_stateless_streaming_text_with_developer_instructions() {
    let body = preview_body(
        "synthetic-catalogue-slug",
        "Answer briefly.",
        &[
            text("user", "What comes after A?"),
            text("assistant", "B."),
            text("user", "And after that?"),
        ],
        &RequestOptions::default(),
    )
    .unwrap();
    let body: Value = serde_json::from_slice(&serde_json::to_vec(&body).unwrap()).unwrap();

    // Exact object equality also pins absence of previous_response_id, tools,
    // instructions, and every other field outside this prototype's contract.
    assert_eq!(
        body,
        json!({
            "model": "synthetic-catalogue-slug",
            "input": [
                {"role": "developer", "content": [{"type": "input_text", "text": "Answer briefly."}]},
                {"role": "user", "content": [{"type": "input_text", "text": "What comes after A?"}]},
                {"role": "assistant", "content": [{"type": "input_text", "text": "B."}]},
                {"role": "user", "content": [{"type": "input_text", "text": "And after that?"}]},
            ],
            "store": false,
            "stream": true,
        })
    );
}

fn assert_refused(history: &[ChatMessage], options: &RequestOptions, expected: &str) {
    match preview_body(
        "synthetic-catalogue-slug",
        "Answer briefly.",
        history,
        options,
    ) {
        Err(ProviderError::Configuration(reason)) => assert!(reason.contains(expected), "{reason}"),
        other => panic!("expected refusal before body construction: {other:?}"),
    }
}

#[test]
fn preview_refuses_options_before_building_a_body() {
    let history = [text("user", "Hello.")];
    for limit in [0, 64] {
        assert_refused(
            &history,
            &RequestOptions {
                max_output_tokens: Some(limit),
                ..Default::default()
            },
            "max_output_tokens",
        );
    }
    assert_refused(
        &history,
        &RequestOptions {
            tools: vec![ToolSchema::default()],
            ..Default::default()
        },
        "tools",
    );
    for reasoning in [
        ReasoningConfig::Effort(ReasoningEffort::High),
        ReasoningConfig::BudgetTokens(64),
    ] {
        assert_refused(
            &history,
            &RequestOptions {
                reasoning: Some(reasoning),
                ..Default::default()
            },
            "reasoning controls",
        );
    }
}

#[test]
fn preview_refuses_unclassified_roles_tool_history_and_staged_fields() {
    let options = RequestOptions::default();
    for role in ["system", "developer", "unknown"] {
        assert_refused(&[text(role, "History.")], &options, "user or assistant");
    }
    for message in [
        text("tool", "History."),
        ChatMessage {
            tool_calls: Some(vec![]),
            ..text("assistant", "History.")
        },
        ChatMessage {
            tool_call_id: Some("synthetic-call".into()),
            ..text("assistant", "History.")
        },
        ChatMessage {
            tool_name: Some("synthetic-tool".into()),
            ..text("user", "History.")
        },
    ] {
        assert_refused(&[message], &options, "tool history");
    }
    for (message, expected) in [
        (
            ChatMessage {
                media: Some(vec![MediaPart {
                    media_type: "image/png".into(),
                    data: "fixture".into(),
                }]),
                ..text("user", "History.")
            },
            "media attachments",
        ),
        (
            ChatMessage {
                reasoning: Some("fixture".into()),
                ..text("assistant", "History.")
            },
            "prior reasoning",
        ),
        (
            ChatMessage {
                reasoning_signature: Some("fixture".into()),
                ..text("assistant", "History.")
            },
            "reasoning_signature",
        ),
    ] {
        assert_refused(&[message], &options, expected);
    }
}

#[test]
fn generic_responses_body_preserves_system_and_options_with_opt_in_storage() {
    let options = RequestOptions {
        max_output_tokens: Some(64),
        reasoning: Some(ReasoningConfig::Effort(ReasoningEffort::High)),
        ..Default::default()
    };
    let messages = [text("system", "Answer briefly."), text("user", "Hello.")];
    let mut expected = json!({
        "model": "generic-fixture-model",
        "input": [
            {"role": "system", "content": [{"type": "input_text", "text": "Answer briefly."}]},
            {"role": "user", "content": [{"type": "input_text", "text": "Hello."}]},
        ],
        "stream": true,
        "max_output_tokens": 64,
        "reasoning": {"effort": "high"},
    });
    assert_eq!(
        ProviderClient::openai_responses_body("generic-fixture-model", &messages, &options, false)
            .unwrap(),
        expected
    );
    expected["store"] = Value::Bool(false);
    assert_eq!(
        ProviderClient::openai_responses_body("generic-fixture-model", &messages, &options, true)
            .unwrap(),
        expected
    );
}

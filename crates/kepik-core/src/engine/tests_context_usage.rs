//! Provider-observed input is a fact of one completed request, not the last
//! legacy Usage sample or a sum across the turn.

use super::engine_event::ProviderContextStage;
use super::tests::{Harness, Response, ScriptedProvider};
use crate::provider::{ProviderEvent, ProviderProtocol, Usage};
use crate::EngineEvent;
use serde_json::{json, Value};

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn anthropic_start(usage: Value) -> String {
    frame(json!({"type":"message_start", "message":{"usage":usage}}))
}

fn anthropic_done(usage: Value) -> String {
    [
        frame(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"answer"}})),
        frame(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":usage})),
        frame(json!({"type":"message_stop"})),
    ]
    .concat()
}

#[tokio::test]
async fn context_usage_preserves_anthropic_input_and_cache_on_output_only_delta() {
    let start = json!({"input_tokens":7,"cache_read_input_tokens":80,"cache_creation_input_tokens":13,"output_tokens":0});
    let end = json!({"output_tokens":300});
    let provider = ScriptedProvider::start(vec![Response::sse(
        anthropic_start(start.clone()) + &anthropic_done(end.clone()),
    )])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    let (result, output) = harness.run().await;
    result.unwrap();
    let rows = harness.events();
    let request = rows
        .iter()
        .find(|row| row.kind() == Some("provider_request"))
        .unwrap();
    let done = rows
        .iter()
        .find(|row| row.kind() == Some("provider_done"))
        .unwrap();
    assert_eq!(done.get("request_id"), request.get("request_id"));
    assert_eq!(done.get("turn_id"), request.get("turn_id"));
    assert_eq!(done.get("model"), request.get("model"));
    assert_eq!(done.get("context_n"), request.get("n"));
    assert_eq!(
        done.get("context_usage"),
        Some(&json!({
            "input_tokens":7, "cache_read_input_tokens":80,
            "cache_creation_input_tokens":13, "output_tokens":300,
        }))
    );
    // Do not reinterpret compatibility samples or overwrite their raw bytes.
    let legacy = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::Provider(ProviderEvent::Usage(usage)) => Some(usage),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(legacy.len(), 2);
    assert_eq!(legacy[0].raw, start);
    assert_eq!(legacy[0].prompt_tokens, Some(7));
    assert_eq!(legacy[1].raw, end);
    assert_eq!(legacy[1].prompt_tokens, None);
    provider.finish().await;
}

#[tokio::test]
async fn context_usage_replaces_cumulative_counters_including_reported_zero() {
    let body = anthropic_start(
        json!({"input_tokens":7,"cache_read_input_tokens":100,"cache_creation_input_tokens":3,"output_tokens":0}),
    ) + &frame(
        json!({"type":"message_delta","usage":{"input_tokens":0,"cache_read_input_tokens":90,"output_tokens":10}}),
    ) + &anthropic_done(json!({"cache_creation_input_tokens":0,"output_tokens":12}));
    let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    harness.run().await.0.unwrap();
    let rows = harness.events();
    let done = rows
        .iter()
        .find(|row| row.kind() == Some("provider_done"))
        .unwrap();
    assert_eq!(
        done.get("context_usage"),
        Some(&json!({
            "input_tokens":0, "cache_read_input_tokens":90,
            "cache_creation_input_tokens":0, "output_tokens":12,
        }))
    );
    provider.finish().await;
}

#[tokio::test]
async fn context_usage_attempts_and_turns_do_not_inherit_usage() {
    let failed_usage = json!({"input_tokens":9,"cache_read_input_tokens":99});
    let failed = anthropic_start(failed_usage.clone())
        + &frame(json!({"type":"error","error":{"message":"retry fixture"}}));
    let answer_without_usage = [
        frame(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"retry answer"}})),
        frame(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}})),
        frame(json!({"type":"message_stop"})),
    ]
    .concat();
    let provider = ScriptedProvider::start(vec![
        Response::sse(failed),
        Response::sse(answer_without_usage),
        Response::sse(anthropic_start(json!({"input_tokens":0})) + &anthropic_done(json!({}))),
        Response::sse(anthropic_done(json!({"output_tokens":13}))),
    ])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    let (result, output) = harness.run().await;
    result.unwrap();
    let legacy: Vec<_> = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::Provider(ProviderEvent::Usage(usage)) => Some(&usage.raw),
            _ => None,
        })
        .collect();
    assert_eq!(legacy, vec![&failed_usage]);
    for _ in 0..2 {
        harness.run().await.0.unwrap();
    }
    let rows = harness.events();
    let requests: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("provider_request"))
        .collect();
    let done: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("provider_done"))
        .collect();
    assert_eq!(requests.len(), 4);
    assert_eq!(done.len(), 3);
    let error = rows
        .iter()
        .find(|row| row.kind() == Some("provider_error"))
        .unwrap();
    assert_eq!(error.get("request_id"), requests[0].get("request_id"));
    assert_ne!(requests[0].get("request_id"), requests[1].get("request_id"));
    assert_eq!(requests[0].get("turn_id"), requests[1].get("turn_id"));
    for (request, done) in requests[1..].iter().zip(&done) {
        assert_eq!(done.get("request_id"), request.get("request_id"));
        assert_eq!(done.get("turn_id"), request.get("turn_id"));
    }
    assert_eq!(
        done[0].get("context_usage"),
        None,
        "retry has no input report"
    );
    assert_eq!(
        done[1].get("context_usage"),
        Some(&json!({"input_tokens":0}))
    );
    assert_eq!(
        done[2].get("context_usage"),
        None,
        "later turn has no input report"
    );
    let assistants: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("assistant"))
        .collect();
    assert_eq!(assistants.len(), 3);
    assert_eq!(assistants[0].get("turn_id"), done[0].get("turn_id"));
    assert_eq!(assistants[0].get("text"), Some(&json!("retry answer")));
    assert_eq!(assistants[0].get("usage"), Some(&Value::Null));
    assert_eq!(
        assistants[2].get("usage").unwrap()["raw"],
        json!({"output_tokens":13}),
        "the assistant retains the actual sample even without a context observation"
    );
    provider.finish().await;
}

#[tokio::test]
async fn context_usage_cache_only_anthropic_sample_is_not_a_complete_observation() {
    let provider = ScriptedProvider::start(vec![Response::sse(
        anthropic_start(json!({"cache_read_input_tokens":80}))
            + &anthropic_done(json!({"output_tokens":12})),
    )])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    harness.run().await.0.unwrap();
    let done = harness
        .events()
        .into_iter()
        .find(|row| row.kind() == Some("provider_done"))
        .unwrap();
    assert_eq!(done.get("context_usage"), None);
    provider.finish().await;
}

#[tokio::test]
async fn context_usage_anthropic_invalid_cache_hides_only_the_context_observation() {
    for (cache_key, start) in [
        (
            "cache_read_input_tokens",
            json!({"input_tokens":7,"cache_creation_input_tokens":13}),
        ),
        (
            "cache_creation_input_tokens",
            json!({"input_tokens":7,"cache_read_input_tokens":80,"cache_creation_input_tokens":13}),
        ),
    ] {
        let invalid = json!({(cache_key): "bad"});
        for repaired in [false, true] {
            let mut end = json!({"output_tokens":12,(cache_key):null});
            let expected = repaired.then(|| {
                end[cache_key] = json!(0);
                let mut usage = start.clone();
                usage[cache_key] = json!(0);
                usage["output_tokens"] = json!(12);
                usage
            });
            let provider = ScriptedProvider::start(vec![Response::sse(
                anthropic_start(start.clone())
                    + &frame(json!({"type":"message_delta","usage":invalid}))
                    + &anthropic_done(end.clone()),
            )])
            .await;
            let mut harness = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
            let (result, output) = harness.run().await;
            result.unwrap();
            let done = harness
                .events()
                .into_iter()
                .find(|row| row.kind() == Some("provider_done"))
                .unwrap();
            assert_eq!(done.get("context_usage"), expected.as_ref(), "{cache_key}");

            let mut legacy = Vec::new();
            let mut observations = Vec::new();
            for event in output {
                match event {
                    EngineEvent::Provider(ProviderEvent::Usage(usage)) => legacy.push(usage),
                    EngineEvent::ProviderContext {
                        stage: ProviderContextStage::Done,
                        context_usage,
                        ..
                    } => observations.push(context_usage.map(|usage| json!(usage))),
                    _ => {}
                }
            }
            assert_eq!(observations, vec![expected], "{cache_key}");
            assert_eq!(
                legacy,
                [
                    Usage {
                        prompt_tokens: Some(7),
                        completion_tokens: None,
                        total_tokens: None,
                        raw: start.clone(),
                    },
                    Usage {
                        prompt_tokens: None,
                        completion_tokens: None,
                        total_tokens: None,
                        raw: invalid.clone(),
                    },
                    Usage {
                        prompt_tokens: None,
                        completion_tokens: Some(12),
                        total_tokens: None,
                        raw: end,
                    },
                ]
            );
            provider.finish().await;
        }
    }
}

#[tokio::test]
async fn context_usage_openai_keeps_inclusive_input_without_cache_double_count() {
    let provider = ScriptedProvider::start(vec![Response::sse(
        frame(json!({"choices":[{"delta":{"content":"answer"},"finish_reason":"stop"}]}))
            + &frame(json!({"usage":{"prompt_tokens":50,"prompt_tokens_details":{"cached_tokens":45},"completion_tokens":70,"total_tokens":120}}))
            + "data: [DONE]\n\n",
    )])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAi);
    harness.run().await.0.unwrap();
    let rows = harness.events();
    let done = rows
        .iter()
        .find(|row| row.kind() == Some("provider_done"))
        .unwrap();
    assert_eq!(
        done.get("context_usage"),
        Some(&json!({"input_tokens":50,"output_tokens":70}))
    );
    provider.finish().await;
}

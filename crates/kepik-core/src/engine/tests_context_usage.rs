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
    // Anthropic's additive counters mirror into the normalized shape.
    assert_eq!(
        done.get("usage"),
        Some(&json!({
            "input_tokens":7, "cache_read_tokens":80,
            "cache_creation_tokens":13, "output_tokens":300,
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
    // The inclusive breakdown rides the normalized observation instead:
    // reported for journals, never added to the input total.
    assert_eq!(
        done.get("usage"),
        Some(&json!({"input_tokens":50,"cache_read_tokens":45,"output_tokens":70}))
    );
    provider.finish().await;
}

#[tokio::test]
async fn normalized_usage_carries_responses_cache_breakdown_without_double_counting() {
    let provider = ScriptedProvider::start(vec![Response::sse(
        frame(json!({"type":"response.output_text.delta","delta":"answer"}))
            + &frame(json!({"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":50,"input_tokens_details":{"cached_tokens":45,"cache_write_tokens":5},"output_tokens":70,"total_tokens":120}}})),
    )])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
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
    assert_eq!(
        done.get("usage"),
        Some(&json!({
            "input_tokens":50, "cache_read_tokens":45,
            "cache_write_tokens":5, "output_tokens":70,
        }))
    );
    assert_eq!(
        done.get("usage_suppressed"),
        None,
        "a valid observation never carries the suppression signal"
    );
    provider.finish().await;
}

#[tokio::test]
async fn normalized_usage_suppressed_when_responses_cache_exceeds_input() {
    let provider = ScriptedProvider::start(vec![Response::sse(
        frame(json!({"type":"response.output_text.delta","delta":"answer"}))
            + &frame(json!({"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":50,"input_tokens_details":{"cached_tokens":80},"output_tokens":70,"total_tokens":120}}})),
    )])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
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
    assert_eq!(done.get("usage"), None);
    assert_eq!(
        done.get("usage_suppressed"),
        Some(&json!(true)),
        "the suppression signal reaches the journal"
    );
    provider.finish().await;
}

#[tokio::test]
async fn normalized_usage_suppressed_when_write_alone_exceeds_input() {
    let provider = ScriptedProvider::start(vec![Response::sse(
        frame(json!({"type":"response.output_text.delta","delta":"answer"}))
            + &frame(json!({"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":50,"input_tokens_details":{"cache_write_tokens":80},"output_tokens":70,"total_tokens":120}}})),
    )])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    harness.run().await.0.unwrap();
    let rows = harness.events();
    let done = rows
        .iter()
        .find(|row| row.kind() == Some("provider_done"))
        .unwrap();
    assert_eq!(done.get("usage"), None);
    assert_eq!(done.get("usage_suppressed"), Some(&json!(true)));
    provider.finish().await;
}

#[tokio::test]
async fn normalized_usage_carries_gemini_cached_content_count() {
    let provider = ScriptedProvider::start(vec![Response::sse(
        frame(json!({"candidates":[{"content":{"parts":[{"text":"answer"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":50,"cachedContentTokenCount":45,"candidatesTokenCount":70,"totalTokenCount":120}})),
    )])
    .await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::Gemini, "fixture-model");
    harness.run().await.0.unwrap();
    let rows = harness.events();
    let done = rows
        .iter()
        .find(|row| row.kind() == Some("provider_done"))
        .unwrap();
    assert_eq!(
        done.get("usage"),
        Some(&json!({"input_tokens":50,"cache_read_tokens":45,"output_tokens":70}))
    );
    provider.finish().await;
}

#[test]
fn observed_usage_totals_sum_provider_done_only() {
    let events = vec![
        json!({"kind":"provider_done","request_id":"r1",
               "context_usage":{"input_tokens":100,"output_tokens":10},
               "usage":{"input_tokens":100,"cache_read_tokens":40,"output_tokens":10}}),
        json!({"kind":"provider_done","request_id":"r2",
               "context_usage":{"input_tokens":200,"output_tokens":20},
               "usage":{"input_tokens":200,"cache_read_tokens":0,"output_tokens":20}}),
        // Raw assistant usage is never summed a second time.
        json!({"kind":"assistant","usage":{"raw":{"input_tokens":999}}}),
    ];
    let totals = super::observed_usage_totals(&events);
    assert_eq!(totals.input_tokens, Some(300));
    assert_eq!(totals.cache_read_tokens, Some(40));
    assert_eq!(totals.output_tokens, Some(30));
    assert_eq!(totals.requests, 2);
    assert!(!totals.partial);
}

#[tokio::test]
async fn normalized_usage_suppressed_when_responses_cache_sum_exceeds_input() {
    let provider = ScriptedProvider::start(vec![Response::sse(
        frame(json!({"type":"response.output_text.delta","delta":"answer"}))
            + &frame(json!({"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":50,"input_tokens_details":{"cached_tokens":40,"cache_write_tokens":20},"output_tokens":70,"total_tokens":120}}})),
    )])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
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
    assert_eq!(done.get("usage"), None);
    assert_eq!(done.get("usage_suppressed"), Some(&json!(true)));
    provider.finish().await;
}

#[test]
fn observed_usage_totals_counts_anthropic_cache_additively() {
    // Vertical fixture: uncached 7 + read 80 + creation 13 = 100 total
    // input for Anthropic; the inclusive routes keep input as reported.
    let events = vec![json!({"kind":"provider_done","request_id":"r1",
           "context_usage":{"input_tokens":7,"cache_read_input_tokens":80,"cache_creation_input_tokens":13,"output_tokens":300},
           "usage":{"input_tokens":7,"cache_read_tokens":80,"cache_creation_tokens":13,"output_tokens":300}})];
    let totals = super::observed_usage_totals(&events);
    assert_eq!(totals.input_tokens, Some(100));
    assert_eq!(totals.cache_read_tokens, Some(80));
    assert_eq!(totals.output_tokens, Some(300));
    assert_eq!(totals.requests, 1);
    assert!(!totals.partial);
}

#[test]
fn observed_usage_totals_dedupes_and_flags_each_coverage_hole() {
    let done = |id: &str, input: u64, cached: Option<u64>| {
        let mut row = json!({"kind":"provider_done","request_id":id,
               "context_usage":{"input_tokens":input,"output_tokens":10}});
        if let Some(c) = cached {
            row["usage"] = json!({"input_tokens":input,"cache_read_tokens":c,"output_tokens":10});
        }
        row
    };
    // Duplicate provider_done for one request_id counts once.
    let totals =
        super::observed_usage_totals(&[done("r1", 100, Some(40)), done("r1", 100, Some(40))]);
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.input_tokens, Some(100));
    assert_eq!(totals.cache_read_tokens, Some(40));
    assert!(!totals.partial, "clean distinct coverage stays complete");
    // Cancellation makes coverage partial (remote outcome unknown).
    let totals = super::observed_usage_totals(&[
        done("r1", 100, Some(40)),
        json!({"kind":"provider_cancelled","request_id":"r2"}),
    ]);
    assert!(totals.partial);
    // A request with no terminal row is partial.
    let totals = super::observed_usage_totals(&[
        json!({"kind":"provider_request","request_id":"r9"}),
        done("r1", 100, Some(40)),
    ]);
    assert!(totals.partial);
    // Review calls consume unobserved tokens: partial.
    let totals = super::observed_usage_totals(&[
        done("r1", 100, Some(40)),
        json!({"kind":"review","request_id":"rv1"}),
    ]);
    assert!(totals.partial);
    // A context-gate-refused review made no remote call: not partial.
    let totals = super::observed_usage_totals(&[
        done("r1", 100, Some(40)),
        json!({"kind":"review","review_error":"review input exceeds available context"}),
    ]);
    assert!(!totals.partial);
    // Mixed cache reporting across attempts is partial; the reported
    // dimension still sums what was observed.
    let totals = super::observed_usage_totals(&[done("r1", 100, Some(40)), done("r2", 200, None)]);
    assert!(totals.partial);
    assert_eq!(totals.cache_read_tokens, Some(40));
    // Output never reported: dimension stays absent (None), not zero.
    let totals = super::observed_usage_totals(&[json!({"kind":"provider_done","request_id":"r1",
               "context_usage":{"input_tokens":100}})]);
    assert_eq!(totals.input_tokens, Some(100));
    assert_eq!(totals.output_tokens, None);
    assert!(totals.partial);
    // Explicitly suppressed normalized observation (incoherent cache)
    // is signaled, not silently absent.
    let totals = super::observed_usage_totals(&[json!({"kind":"provider_done","request_id":"r1",
               "context_usage":{"input_tokens":100,"output_tokens":10},
               "usage_suppressed":true})]);
    assert!(totals.partial);
}

#[test]
fn observed_usage_totals_marks_gaps_partial_and_keeps_cache_absent() {
    let events = vec![
        json!({"kind":"provider_done","request_id":"r1",
               "context_usage":{"input_tokens":100}}),
        json!({"kind":"provider_done","request_id":"r2"}),
        json!({"kind":"provider_error","request_id":"r3","error":"boom"}),
    ];
    let totals = super::observed_usage_totals(&events);
    assert_eq!(totals.input_tokens, Some(100));
    assert_eq!(totals.cache_read_tokens, None);
    assert_eq!(totals.requests, 2);
    assert_eq!(totals.attempts, 3);
    assert_eq!(totals.observations, 1);
    assert!(totals.partial);
}

fn child_receipt(id: &str, begin: usize, end: usize) -> Value {
    json!({
        "kind":"subagent_finish", "child_session_id":id, "handle":"sub_1", "call_id":"read",
        "child_usage":{"begin":begin,"end":end,"attempts":1,"requests":1,"observations":1,
                       "input_tokens":11,"output_tokens":5,"cache_read_tokens":3,"partial":false}
    })
}

#[test]
fn observed_usage_totals_keep_legacy_cache_without_inventing_a_split() {
    let rows = [json!({"kind":"provider_done","usage":{"cache_read_tokens":30}})];
    let totals = super::observed_usage_totals(&rows);
    assert_eq!(totals.attempts, 1);
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.observations, 0);
    assert_eq!(totals.cache_read_tokens, Some(30));
    assert_eq!(totals.input_tokens, None);
    assert_eq!(totals.output_tokens, None);
    assert!(totals.partial);
}

#[test]
fn observed_usage_totals_fold_children_and_reviews_once_per_attempt() {
    let review = json!({"kind":"context_review","request_id":"review","action":"select",
                        "context_usage":{"input_tokens":17,"output_tokens":12},
                        "usage":{"cache_read_tokens":0}});
    let events = [
        json!({"kind":"provider_request","request_id":"reply"}),
        json!({"kind":"provider_done","request_id":"reply",
               "context_usage":{"input_tokens":20,"output_tokens":6},
               "usage":{"cache_read_tokens":4}}),
        review.clone(),
        review,
        json!({"kind":"subagent_spawn","child_session_id":"first"}),
        json!({"kind":"subagent_progress","tokens_used":999}),
        child_receipt("first", 1, 8),
        child_receipt("second", 1, 8),
        // Same child and handle after Play, then a late duplicate.
        child_receipt("first", 8, 15),
        child_receipt("first", 1, 8),
    ];
    let totals = super::observed_usage_totals(&events);
    assert_eq!(totals.attempts, 5);
    assert_eq!(totals.requests, 5);
    assert_eq!(totals.observations, 5);
    assert_eq!(totals.input_tokens, Some(70));
    assert_eq!(totals.output_tokens, Some(33));
    assert_eq!(totals.cache_read_tokens, Some(13));
    assert!(!totals.partial);

    let rows: Vec<_> = events
        .iter()
        .map(|event| crate::journal::JournalEvent {
            fields: event.as_object().unwrap().clone(),
        })
        .collect();
    assert_eq!(super::observed_journal_usage(&rows), totals);
    assert_eq!(super::observed_journal_usage(&rows[2..4]).attempts, 1);
}

#[test]
fn observed_usage_follows_fork_replay_and_cuts_without_charging_inherited_work() {
    use super::{observed_journal_usage, ObservedUsageTotals};
    use crate::journal::Journal;

    let home = tempfile::tempdir().unwrap();
    let mut parent =
        Journal::create_session(home.path(), "origin", home.path(), None, "model").unwrap();
    let inherited = json!({"request_id":"reply","context_usage":{"input_tokens":101,"output_tokens":7},
                           "usage":{"cache_read_tokens":35}});
    for (kind, fields) in [
        ("turn_start", json!({"turn_id":"one"})),
        ("user", json!({"text":"first"})),
        ("provider_done", inherited.clone()),
        ("turn_end", json!({"reason":"done"})),
        ("meta", json!({"title":"updated"})),
        ("turn_start", json!({"turn_id":"two"})),
        ("user", json!({"text":"second"})),
        ("subagent_finish", child_receipt("reader", 1, 8)),
        ("context_review", json!({"request_id":"legacy"})),
        ("turn_end", json!({"reason":"done"})),
    ] {
        parent.emit(kind, fields).unwrap();
    }
    let boundary = parent.event_count();
    parent.emit("note", json!({"text":"later"})).unwrap();
    let mut branch = parent.fork("branch", Some(boundary)).unwrap();
    // The full input observation remains usable by context sizing.
    assert_eq!(
        branch.events()[3].get("context_usage"),
        inherited.get("context_usage")
    );
    assert_eq!(
        observed_journal_usage(branch.events()),
        ObservedUsageTotals::default()
    );
    let local_start = branch.event_count();
    branch
        .emit("turn_start", json!({"turn_id":"local"}))
        .unwrap();
    let local = json!({"request_id":"reply","context_usage":{"input_tokens":20,"output_tokens":6},
                       "usage":{"cache_read_tokens":4}});
    branch.emit("provider_done", local.clone()).unwrap();
    branch.emit("provider_done", local.clone()).unwrap();
    branch
        .emit("subagent_finish", child_receipt("new", 1, 8))
        .unwrap();
    branch.emit("turn_end", json!({"reason":"done"})).unwrap();
    let mut reopened = Journal::open_existing(home.path(), "branch").unwrap();
    let totals = observed_journal_usage(reopened.events());
    assert_eq!(totals.input_tokens, Some(31));
    assert_eq!(totals.output_tokens, Some(11));
    assert_eq!(totals.cache_read_tokens, Some(7));
    assert_eq!(totals.requests, 2);
    assert!(!totals.partial);
    let raw: Vec<_> = reopened.events().iter().map(|e| e.to_value()).collect();
    assert_eq!(super::observed_usage_totals(&raw), totals);
    let nested = reopened.fork("nested", None).unwrap();
    assert_eq!(
        observed_journal_usage(nested.events()),
        ObservedUsageTotals::default()
    );

    reopened.cut_and_archive(local_start, "undo", None).unwrap();
    assert_eq!(
        observed_journal_usage(reopened.events()),
        ObservedUsageTotals::default()
    );
    // Edit the second inherited turn. Its old positions now hold new work.
    reopened.cut_and_archive(5, "edit", None).unwrap();
    reopened
        .emit("turn_start", json!({"turn_id":"replacement"}))
        .unwrap();
    reopened.emit("provider_done", local).unwrap();
    let edited = Journal::open_existing(home.path(), "branch").unwrap();
    assert_eq!(
        observed_journal_usage(edited.events()).input_tokens,
        Some(20)
    );
}

#[test]
fn observed_usage_requires_a_known_fork_boundary_but_keeps_local_child_work() {
    let sample = json!({"kind":"provider_done","request_id":"reply",
                        "context_usage":{"input_tokens":9,"output_tokens":1}});
    for meta in [
        json!({"kind":"meta","parent":"origin"}),
        json!({"kind":"meta","parent":"origin","forked_event_count":2}),
        json!({"kind":"meta","parent":"origin","forked_event_count":-1}),
    ] {
        let usage = super::observed_usage_totals(&[meta, sample.clone()]);
        assert!(usage.partial);
        assert_eq!(usage.input_tokens, None);
    }
    for meta in [
        json!({"kind":"meta","parent":"origin","subagent":true}),
        json!({"kind":"meta","parent":"origin","continued_from":"origin","continued_event_count":24}),
        json!({"kind":"meta","parent":"origin","forked_event_count":0}),
    ] {
        let usage = super::observed_usage_totals(&[meta, sample.clone()]);
        assert_eq!(usage.input_tokens, Some(9));
        assert!(!usage.partial);
    }
}

#[test]
fn observed_usage_totals_reject_conflicting_ranges_and_flag_legacy_children() {
    let first = child_receipt("reader", 5, 12);
    let mut conflicting = first.clone();
    conflicting["child_usage"]["input_tokens"] = json!(80);
    let mut impossible = child_receipt("reader", 12, 19);
    impossible["child_usage"]["observations"] = json!(2);
    for other in [
        conflicting,
        impossible,
        child_receipt("reader", 3, 10),
        child_receipt("reader", 8, 14),
        child_receipt("reader", 12, 12),
        json!({"kind":"subagent_spawn","child_session_id":"unsettled"}),
        json!({"kind":"subagent_finish","child_session_id":"legacy","requests":3}),
    ] {
        let totals = super::observed_usage_totals(&[first.clone(), other.clone()]);
        assert!(totals.partial, "{other}");
        assert_eq!(totals.attempts, 1);
        assert_eq!(totals.input_tokens, Some(11));
    }
    let mut unknown_cache = child_receipt("reader", 12, 19);
    unknown_cache["child_usage"]["cache_read_tokens"] = Value::Null;
    let totals = super::observed_usage_totals(&[first, unknown_cache]);
    assert!(totals.partial);
    assert_eq!(totals.cache_read_tokens, Some(3));
    assert_eq!(totals.input_tokens, Some(22));
}

#[test]
fn observed_usage_totals_keep_valid_samples_on_incomplete_reviews() {
    let interrupted = json!({"kind":"context_review","request_id":"a","action":"timeout",
                             "context_usage":{"input_tokens":8,"output_tokens":0}});
    let totals = super::observed_usage_totals(std::slice::from_ref(&interrupted));
    assert!(totals.partial);
    assert_eq!(totals.input_tokens, Some(8));
    assert_eq!(totals.output_tokens, Some(0));
    let totals = super::observed_usage_totals(&[
        interrupted,
        json!({"kind":"context_review","request_id":"b","action":"cancelled"}),
        json!({"kind":"provider_request","request_id":"c"}),
        json!({"kind":"provider_error","request_id":"c"}),
        json!({"kind":"provider_request","request_id":"d"}),
        json!({"kind":"provider_cancelled","request_id":"d"}),
        json!({"kind":"provider_request","request_id":"e"}),
    ]);
    assert_eq!(totals.attempts, 5);
    assert_eq!(totals.requests, 2);
    assert_eq!(totals.observations, 1);
    assert_eq!(totals.input_tokens, Some(8));
    assert_eq!(totals.output_tokens, Some(0));
    assert!(totals.partial);
}

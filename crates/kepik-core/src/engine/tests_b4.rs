use super::*;
use crate::journal::JournalEvent;
use crate::provider::ProviderProtocol;
use kepik_types::ProviderArtifact;
use serde_json::{json, Value};
use std::time::Duration;

// ---- B4: provider artifact, thinking, usage and finish durability ----------

const SECRET_ARTIFACT_BYTES: &str = "ENCRYPTED-REASONING-SECRET-7f3a";

fn responses_reasoning_delta(text: &str) -> Value {
    json!({"type": "response.reasoning_summary_text.delta", "delta": text})
}

fn responses_artifact_item(id: &str) -> Value {
    json!({"type": "response.output_item.done", "item": {
        "type": "reasoning", "id": id, "encrypted_content": SECRET_ARTIFACT_BYTES,
    }})
}

fn responses_text(text: &str) -> Value {
    json!({"type": "response.output_text.delta", "delta": text})
}

fn responses_completed() -> Value {
    json!({"type": "response.completed", "response": {
        "status": "completed",
        "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5},
    }})
}

fn responses_body(frames: Vec<Value>) -> String {
    frames.into_iter().map(frame).collect()
}

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

/// Exact expected digest, canonicalized (recursively sorted keys) to match the
/// production digest under `serde_json/preserve_order`. Wire key order must not
/// change the digest, so this helper sorts before hashing rather than using
/// `to_vec` directly.
fn artifact_digest(item: &Value) -> String {
    use sha2::{Digest, Sha256};
    fn sort_keys(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let sorted: std::collections::BTreeMap<String, Value> = map
                    .iter()
                    .map(|(key, child)| (key.clone(), sort_keys(child)))
                    .collect();
                Value::Object(sorted.into_iter().collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
            other => other.clone(),
        }
    }
    format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(&sort_keys(item)).unwrap())
    )
}

fn assistant_events(events: &[JournalEvent]) -> Vec<&JournalEvent> {
    events
        .iter()
        .filter(|event| event.kind() == Some("assistant"))
        .collect()
}

fn artifacts_of(event: &JournalEvent) -> Vec<ProviderArtifact> {
    serde_json::from_value(
        event
            .get("provider_artifacts")
            .cloned()
            .unwrap_or(serde_json::Value::Array(vec![])),
    )
    .unwrap_or_default()
}

fn assert_no_raw_artifact_bytes(events: &[JournalEvent]) {
    for event in events {
        let raw = format!("{:?}", event);
        assert!(
            !raw.contains(SECRET_ARTIFACT_BYTES),
            "raw provider artifact bytes leaked into the journal"
        );
    }
}

fn cancel_responses_body_with_everything() -> crate::engine::tests::Response {
    use crate::engine::tests::Response;
    // Five events: reasoning, artifact, text, artifact, completed(usage+finish).
    Response::sse(responses_body(vec![
        responses_reasoning_delta("plan"),
        responses_artifact_item("rs_1"),
        responses_text("partial"),
        json!({"type": "response.reasoning_summary_part.added", "part": {"type": "summary_text"}}),
        responses_completed(),
    ]))
    .pause_after_events(5, Duration::from_millis(300))
}

async fn run_cancelled_responses(response: crate::engine::tests::Response) -> Vec<JournalEvent> {
    use crate::engine::tests::{Harness, ScriptedProvider};
    let provider = ScriptedProvider::start(vec![response]).await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    let cancellation = TurnCancellation::default();
    let cancelled = cancellation.clone();
    let mut output = Vec::new();
    // The Responses parser ends the stream at `response.completed`
    // (provider.rs `if decoder.complete { break }`), so a wall-clock sleep
    // cannot open a mid-stream cancel window after the fact frames: the turn
    // would finalize first. Fire the hard cancel deterministically from the
    // emit callback once the Finish fact is observed — every fact frame
    // (thinking/artifacts/text/usage/finish) has then been accumulated, and
    // the engine cancels at its next stream select before finalizing. The
    // assertions below are unchanged from the contract's named regressions.
    let result = harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| {
            if matches!(event, EngineEvent::Provider(ProviderEvent::Finish(_))) {
                assert!(cancelled.cancel());
            }
            output.push(event);
        })
        .await
        .map_err(|error| error.to_string());
    result.unwrap();
    let events = harness.events();
    let _ = provider.finish().await;
    events
}

#[tokio::test]
async fn cancel_terminal_retains_thinking_usage_finish_and_artifacts() {
    let events = run_cancelled_responses(cancel_responses_body_with_everything()).await;
    let assistants = assistant_events(&events);
    assert_eq!(assistants.len(), 1);
    let assistant = assistants[0];
    assert_eq!(assistant.get("text"), Some(&json!("partial")));
    assert_eq!(assistant.get("interrupted"), Some(&json!(true)));
    assert_eq!(assistant.get("thinking"), Some(&json!("plan")));
    assert_eq!(
        assistant.get("usage").unwrap()["total_tokens"],
        json!(5),
        "usage known at cancel must be retained"
    );
    assert!(
        assistant
            .get("finish_metadata")
            .is_some_and(|value| !value.is_null()),
        "finish metadata known at cancel must be retained"
    );
    let artifacts = artifacts_of(assistant);
    assert_eq!(artifacts.len(), 2);
    assert_no_raw_artifact_bytes(&events);
}

#[tokio::test]
async fn cancel_with_only_usage_known_is_not_silently_dropped() {
    use crate::engine::tests::Response;
    let provider_body = Response::sse(responses_body(vec![responses_completed()]))
        .pause_after_events(1, Duration::from_millis(300));
    let events = run_cancelled_responses(provider_body).await;
    let assistants = assistant_events(&events);
    assert_eq!(
        assistants.len(),
        1,
        "usage-only facts need a terminal record"
    );
    assert_eq!(assistants[0].get("text"), Some(&json!("")));
    assert_eq!(assistants[0].get("interrupted"), Some(&json!(true)));
    assert_eq!(
        assistants[0].get("usage").unwrap()["total_tokens"],
        json!(5)
    );
    assert_eq!(
        events.last().unwrap().get("status"),
        Some(&json!("cancelled"))
    );
}

async fn run_failed_responses_with_artifact() -> Vec<JournalEvent> {
    use crate::engine::tests::{Harness, Response, ScriptedProvider};
    const CODE: &str = "subscription_sharing_usage_unavailable";
    const RAW_MESSAGE: &str = "fixture-private-mid-stream-failure";
    let body = responses_body(vec![
        responses_reasoning_delta("plan"),
        responses_artifact_item("rs_1"),
        responses_text("partial"),
        json!({"type": "error", "code": CODE, "message": RAW_MESSAGE}),
    ]);
    // A terminal Responses SSE failure ends this attempt. Preserve the
    // known artifact and safe error code without replaying the request.
    let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    let (result, _output) = harness.run().await;
    let error = result.unwrap_err();
    assert!(error.contains(CODE));
    assert!(!error.contains(RAW_MESSAGE));
    let events = harness.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("provider_request"))
            .count(),
        1
    );
    assert!(events
        .iter()
        .all(|event| !format!("{event:?}").contains(RAW_MESSAGE)));
    let end = events.last().unwrap();
    assert_eq!(end.kind(), Some("turn_end"));
    assert_eq!(end.get("reason"), Some(&json!("error")));
    assert_eq!(provider.finish().await.len(), 1);
    events
}

#[tokio::test]
async fn error_terminal_journals_typed_artifacts_without_raw_bytes() {
    let events = run_failed_responses_with_artifact().await;
    let assistants = assistant_events(&events);
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistants[0].get("text"), Some(&json!("partial")));
    assert_eq!(assistants[0].get("partial"), Some(&json!(true)));
    let artifacts = artifacts_of(assistants[0]);
    assert_eq!(artifacts.len(), 1);
    assert_eq!(
        artifacts[0].lifecycle,
        kepik_types::ProviderArtifactLifecycle::NotRetained
    );
    assert_no_raw_artifact_bytes(&events);
}

#[tokio::test]
async fn cancel_and_error_terminals_carry_the_same_assistant_fields() {
    let cancel_events = run_cancelled_responses(cancel_responses_body_with_everything()).await;
    let error_events = run_failed_responses_with_artifact().await;
    let keys = |events: &[JournalEvent]| {
        let assistant = assistant_events(events)[0];
        let mut keys = assistant
            .raw_fields()
            .keys()
            .filter(|key| !matches!(key.as_str(), "n" | "ts" | "kind" | "type"))
            .cloned()
            .collect::<Vec<_>>();
        keys.sort();
        keys
    };
    assert_eq!(keys(&cancel_events), keys(&error_events));
}

// ---- SYN-06 named regressions (M1 retention policy) -------------------------

/// A Responses function-call item pair (added + arguments.done) that the parser
/// turns into one finalized `ToolCall` at `response.completed`.
fn responses_function_call(
    item_id: &str,
    call_id: &str,
    name: &str,
    arguments: Value,
    output_index: u64,
) -> Vec<Value> {
    vec![
        json!({"type":"response.output_item.added","output_index":output_index,
            "item":{"type":"function_call","id":item_id,"call_id":call_id,"name":name}}),
        json!({"type":"response.function_call_arguments.done","item_id":item_id,
            "arguments":arguments.to_string()}),
    ]
}

#[tokio::test]
async fn success_assistant_retains_typed_artifacts_without_raw_bytes() {
    use crate::engine::tests::{Harness, Response, ScriptedProvider};
    let item = json!({"type":"reasoning","id":"rs_1","encrypted_content":SECRET_ARTIFACT_BYTES});
    let body = responses_body(vec![
        responses_reasoning_delta("plan"),
        responses_artifact_item("rs_1"),
        responses_text("answer"),
        responses_completed(),
    ]);
    let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    let (result, live) = harness.run().await;
    result.unwrap();
    assert!(!format!("{live:?}").contains(SECRET_ARTIFACT_BYTES));
    let events = harness.events();
    let assistants = assistant_events(&events);
    assert_eq!(assistants.len(), 1);
    let assistant = assistants[0];
    assert_eq!(assistant.get("text"), Some(&json!("answer")));
    // D3 guard: pre-existing success usage/finish retention is preserved.
    assert_eq!(assistant.get("usage").unwrap()["total_tokens"], json!(5));
    assert!(assistant
        .get("finish_metadata")
        .is_some_and(|value| !value.is_null()));
    let artifacts = artifacts_of(assistant);
    assert_eq!(artifacts.len(), 1);
    assert_eq!(
        artifacts[0].lifecycle,
        kepik_types::ProviderArtifactLifecycle::NotRetained
    );
    assert_eq!(
        artifacts[0].replay,
        kepik_types::ProviderArtifactReplayDisposition::Never
    );
    assert!(
        artifacts[0].raw.is_none(),
        "raw provider bytes must never be journaled"
    );
    assert_eq!(artifacts[0].digest, artifact_digest(&item));
    assert_no_raw_artifact_bytes(&events);
    provider.finish().await;
}

#[tokio::test]
async fn batch_assistant_retains_artifacts_and_terminal_does_not_double_journal() {
    use crate::engine::tests::{Harness, Response, ScriptedProvider};
    // Request 0: artifact + tool batch (committed). Request 1: text + artifact,
    // then a hard cancel fired on the SECOND Finish fact. The batch assistant
    // must carry request-0's artifact; the cancel terminal must carry ONLY
    // request-1's artifact (clear-on-commit, contract B4 / B1 family).
    let mut request0 = vec![responses_artifact_item("rs_0")];
    request0.extend(responses_function_call(
        "fc_0",
        "call-dup-0",
        "read",
        json!({"path":"a.txt"}),
        0,
    ));
    request0.push(responses_completed());
    let request1 = responses_body(vec![
        responses_text("partial"),
        responses_artifact_item("rs_1"),
        responses_completed(),
    ]);
    let provider = ScriptedProvider::start(vec![
        Response::sse(responses_body(request0)),
        Response::sse(request1).pause_after_events(3, Duration::from_millis(300)),
    ])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    let cancellation = TurnCancellation::default();
    let cancelled = cancellation.clone();
    let mut finish_count = 0_u32;
    let mut output = Vec::new();
    let result = harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| {
            if matches!(event, EngineEvent::Provider(ProviderEvent::Finish(_))) {
                finish_count += 1;
                if finish_count == 2 {
                    assert!(cancelled.cancel());
                }
            }
            output.push(event);
        })
        .await
        .map_err(|error| error.to_string());
    result.unwrap();
    let events = harness.events();
    let assistants = assistant_events(&events);
    assert_eq!(
        assistants.len(),
        2,
        "one batch assistant + one cancel terminal"
    );
    let batch = artifacts_of(assistants[0]);
    assert_eq!(batch.len(), 1);
    assert!(batch[0].identity.artifact_id.ends_with(":a0"));
    assert_eq!(
        batch[0].identity.extra.get("provider_item_id"),
        Some(&json!("rs_0"))
    );
    let terminal = assistants[1];
    assert_eq!(terminal.get("interrupted"), Some(&json!(true)));
    assert_eq!(terminal.get("text"), Some(&json!("partial")));
    let terminal_artifacts = artifacts_of(terminal);
    assert_eq!(
        terminal_artifacts.len(),
        1,
        "committed request-0 artifact must not re-journal"
    );
    assert_eq!(
        terminal_artifacts[0].identity.extra.get("provider_item_id"),
        Some(&json!("rs_1"))
    );
    assert_no_raw_artifact_bytes(&events);
    let _ = provider.finish().await;
}

#[tokio::test]
async fn usage_only_error_terminal_is_not_silently_dropped() {
    use crate::engine::tests::{Harness, Response, ScriptedProvider};
    // OpenAi chat: finish + usage known, then a provider error with no text.
    // The error terminal must retain usage (contract B4 symmetry with cancel).
    let body = format!(
        "{}{}{}",
        frame(json!({"choices":[{"delta":{},"finish_reason":"stop"}]})),
        frame(json!({"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}})),
        frame(json!({"error":{"message":"late failure"}})),
    );
    // D2: the late Error frame is retried (bounded budget); the repeated body
    // keeps the terminal message and the usage-only retention being pinned.
    let responses = (0..4).map(|_| Response::sse(body.clone())).collect();
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::new(&provider);
    let (result, _output) = harness.run().await;
    assert!(result.unwrap_err().contains("late failure"));
    let events = harness.events();
    let assistants = assistant_events(&events);
    assert_eq!(
        assistants.len(),
        1,
        "usage-only error needs a terminal record"
    );
    assert_eq!(assistants[0].get("text"), Some(&json!("")));
    assert_eq!(assistants[0].get("interrupted"), Some(&json!(false)));
    assert_eq!(
        assistants[0].get("usage").unwrap()["total_tokens"],
        json!(5)
    );
    provider.finish().await;
}

#[tokio::test]
async fn post_stream_fail_retains_salvage_and_artifacts() {
    use crate::engine::tests::{Harness, Response, ScriptedProvider};
    // Request 0 commits a tool batch; request 1 streams text + artifact and then
    // repeats the call id. The post-stream error terminal must keep the salvage
    // text and the observed artifact (P10) rather than dropping them.
    let mut request0 = responses_function_call("fc_0", "dup", "read", json!({"path":"a.txt"}), 0);
    request0.push(responses_completed());
    let mut request1 = vec![responses_text("salvage"), responses_artifact_item("rs_x")];
    request1.extend(responses_function_call(
        "fc_1",
        "dup",
        "read",
        json!({"path":"a.txt"}),
        0,
    ));
    request1.push(responses_completed());
    let provider = ScriptedProvider::start(vec![
        Response::sse(responses_body(request0)),
        Response::sse(responses_body(request1)),
    ])
    .await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    let (result, _output) = harness.run().await;
    assert!(result.unwrap_err().contains("repeated tool call id"));
    let events = harness.events();
    let assistants = assistant_events(&events);
    assert_eq!(assistants.len(), 2, "batch assistant + error terminal");
    let terminal = assistants[1];
    assert_eq!(terminal.get("text"), Some(&json!("salvage")));
    assert_eq!(terminal.get("interrupted"), Some(&json!(false)));
    let artifacts = artifacts_of(terminal);
    assert_eq!(artifacts.len(), 1);
    assert_eq!(
        artifacts[0].identity.extra.get("provider_item_id"),
        Some(&json!("rs_x"))
    );
    assert_no_raw_artifact_bytes(&events);
    let _ = provider.finish().await;
}

#[test]
fn artifact_overflow_is_explicit_not_silent() {
    // Unit-level: drive the accumulator past the cap. Exactly one marker envelope
    // records the dropped count; nothing is silently lost (P7).
    let mut facts = TerminalFacts::default();
    let raw = json!({"type":"reasoning","id":"rs","encrypted_content":"opaque"});
    let mut ordinal = 0_usize;
    let dropped = 3_usize;
    for _ in 0..(MAX_PROVIDER_ARTIFACTS_PER_REQUEST + dropped) {
        accumulate_provider_artifact(
            "model",
            &mut facts,
            &raw,
            "req",
            ProviderProtocol::OpenAiResponses,
            &mut ordinal,
        );
    }
    assert_eq!(
        facts.artifacts.len(),
        MAX_PROVIDER_ARTIFACTS_PER_REQUEST + 1
    );
    let marker = facts.artifacts.last().unwrap();
    assert_eq!(marker.extra.get("overflow_marker"), Some(&json!(true)));
    assert_eq!(
        marker.extra.get("overflow_count"),
        Some(&json!(dropped as u64))
    );
    assert_eq!(
        marker.lifecycle,
        kepik_types::ProviderArtifactLifecycle::NotRetained
    );
    for envelope in &facts.artifacts {
        assert!(envelope.raw.is_none());
        assert_eq!(
            envelope.lifecycle,
            kepik_types::ProviderArtifactLifecycle::NotRetained
        );
    }
}

#[test]
fn artifact_digest_is_canonical_under_key_reordering() {
    // preserve_order guard: identical content with shuffled wire key order must
    // produce the identical digest, and identity must be deterministic (P2/P3).
    let ordered = json!({"type":"reasoning","id":"rs_1","encrypted_content":"SECRET",
        "nested":{"z":1,"a":2}});
    let shuffled = json!({"nested":{"a":2,"z":1},"encrypted_content":"SECRET",
        "id":"rs_1","type":"reasoning"});
    let a = provider_artifact_envelope(
        "model",
        &ordered,
        "req",
        ProviderProtocol::OpenAiResponses,
        0,
    );
    let b = provider_artifact_envelope(
        "model",
        &shuffled,
        "req",
        ProviderProtocol::OpenAiResponses,
        0,
    );
    assert_eq!(
        a.digest, b.digest,
        "digest must be stable under key reordering"
    );
    assert_eq!(a.digest, artifact_digest(&ordered));
    assert!(a.digest.starts_with("sha256:"));
    assert_eq!(a.identity.artifact_id, "req:a0");
    assert_eq!(a.identity.provider, "openai");
    assert_eq!(a.identity.route, "responses");
    assert_eq!(a.identity.model, "model");
    assert_eq!(a.identity.request_id.as_deref(), Some("req"));
    assert_eq!(
        a.identity.extra.get("provider_item_id"),
        Some(&json!("rs_1"))
    );
    assert!(a.raw.is_none());
    assert_eq!(
        a.replay,
        kepik_types::ProviderArtifactReplayDisposition::Never
    );
    assert_eq!(
        a.schema_version,
        kepik_types::PROVIDER_ARTIFACT_SCHEMA_VERSION
    );
}

#[tokio::test]
async fn facts_only_cancel_preserved_names_assistant_message() {
    use crate::engine::tests::Response;
    let body = Response::sse(responses_body(vec![responses_completed()]))
        .pause_after_events(1, Duration::from_millis(300));
    let events = run_cancelled_responses(body).await;
    let assistants = assistant_events(&events);
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistants[0].get("text"), Some(&json!("")));
    let turn_end = events.last().unwrap();
    assert_eq!(turn_end.kind(), Some("turn_end"));
    let preserved = turn_end.get("preserved").unwrap().as_array().unwrap();
    assert!(
        preserved
            .iter()
            .any(|value| value == &json!("assistant_message")),
        "a facts-only terminal assistant is a preserved assistant_message (P8)"
    );
}

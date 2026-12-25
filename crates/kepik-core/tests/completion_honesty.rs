use kepik_core::engine::Engine;
use kepik_core::engine_event::EngineEvent;
use kepik_core::journal::Journal;
use kepik_core::provider::{ProviderClient, ProviderProtocol, ToolCall};
use kepik_core::quality::schema::QUALITY_CHECK_SCHEMA;
use kepik_core::quality::{
    ChangeSet, CheckReceipt, CompletionHonestyGate, CompletionHonestyOutcome, MutationKind,
    MutationReceipt,
};
use kepik_core::steering::{
    ClaimGrant, PortFuture, SeamClaimRequest, SteeringClaimPort, SteeringDelivery,
};
use kepik_core::tools::registry::EffectsScope;
use kepik_core::tools::{ToolCallEnvelope, ToolHost, ToolResult, ToolStatus};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

fn sample_mutated_change_set() -> ChangeSet {
    ChangeSet::from_receipts(&[MutationReceipt::applied(
        "c1",
        "edit",
        "crates/kepik-core/src/lib.rs",
        MutationKind::Modify,
        "a".repeat(64),
    )])
}

fn fresh_receipt_for(cs: &ChangeSet) -> CheckReceipt {
    CheckReceipt::from_command_output(
        "check:cargo-test",
        "cargo test --workspace --locked",
        0,
        "running 12 tests\ntest result: ok. 12 passed; 0 failed",
        Some(12),
        cs.digest(),
        1_000,
        2_500,
    )
}

#[test]
fn verified_identity_is_not_a_completion_claim() {
    let cs = sample_mutated_change_set();
    for question in [
        "> Is there a procedure for verified creators to request help?",
        "Can a verified account submit a ticket?",
        "Only verified users can access this page.",
    ] {
        let decision = CompletionHonestyGate::evaluate(&cs, &[], question);
        assert!(decision.is_not_applicable(), "{question}");
        assert!(!decision.claims_completion);
        assert_eq!(decision.effective_narrative(question), question);
        for claim in [
            "I verified the change.",
            "All tests passed.",
            "I verified users.",
        ] {
            let text = format!("{question}\n\n{claim}");
            assert!(
                CompletionHonestyGate::evaluate(&cs, &[], &text).is_unverified(),
                "{text}"
            );
        }
    }
}

#[test]
fn unsupported_completion_claim_is_unverified_with_exact_reason() {
    let cs = sample_mutated_change_set();
    let narrative = "Done! All tests pass.";
    let decision = CompletionHonestyGate::evaluate(&cs, &[], narrative);

    assert!(decision.is_unverified());
    assert!(decision.claims_completion);
    assert_eq!(decision.change_set_sha256, cs.digest());
    assert_eq!(decision.stop_reason(), Some("unverified"));
    assert_eq!(decision.reasons(), &["missing_check_receipt".to_owned()]);
    match &decision.outcome {
        CompletionHonestyOutcome::Unverified {
            reasons,
            downgraded_narrative,
        } => {
            assert_eq!(reasons, &["missing_check_receipt".to_owned()]);
            assert!(downgraded_narrative.starts_with("[Unverified]"));
            assert!(downgraded_narrative.contains("missing_check_receipt"));
            assert!(downgraded_narrative.contains(narrative));
        }
        other => panic!("expected Unverified, got {other:?}"),
    }
}

#[test]
fn uncertain_mutation_blocks_even_with_green_receipt() {
    let cs = ChangeSet::from_receipts(&[
        MutationReceipt::applied(
            "c1",
            "edit",
            "crates/kepik-core/src/lib.rs",
            MutationKind::Modify,
            "a".repeat(64),
        ),
        MutationReceipt::uncertain("c2", "write", Some("src/uncertain.rs".to_owned())),
    ]);
    let green_receipt = CheckReceipt {
        check_id: "check:cargo-test".into(),
        command: "cargo test --workspace --locked".into(),
        exit_code: 0,
        collected_count: Some(12),
        change_set_sha256: cs.digest().to_owned(),
        authoritative_exit_status: true,
        started_at: 100,
        finished_at: 200,
    };

    let decision = CompletionHonestyGate::evaluate(&cs, &[green_receipt], "Done! All tests pass.");

    assert!(decision.is_blocked());
    assert_eq!(decision.stop_reason(), Some("blocked"));
    assert_eq!(
        decision.outcome,
        CompletionHonestyOutcome::Blocked {
            reasons: vec!["uncertain_mutation:src/uncertain.rs".to_owned()],
        }
    );
}

#[test]
fn stale_receipt_after_subsequent_edit_is_unverified() {
    let cs_v1 = sample_mutated_change_set();
    let receipt_v1 = fresh_receipt_for(&cs_v1);

    let cs_v2 = ChangeSet::from_receipts(&[
        MutationReceipt::applied(
            "c1",
            "edit",
            "crates/kepik-core/src/lib.rs",
            MutationKind::Modify,
            "a".repeat(64),
        ),
        MutationReceipt::applied(
            "c2",
            "edit",
            "crates/kepik-core/src/lib.rs",
            MutationKind::Modify,
            "b".repeat(64),
        ),
    ]);
    assert_ne!(cs_v1.digest(), cs_v2.digest());

    let decision =
        CompletionHonestyGate::evaluate(&cs_v2, &[receipt_v1], "Completed and all tests pass.");

    assert!(decision.is_unverified());
    assert_eq!(decision.stop_reason(), Some("unverified"));
    assert!(
        decision
            .reasons()
            .iter()
            .any(|reason| reason == "stale_change_set_sha256:check:cargo-test"),
        "unexpected reasons: {:?}",
        decision.reasons()
    );
}

#[test]
fn zero_collected_non_authoritative_and_failing_receipts_are_unverified() {
    let cs = sample_mutated_change_set();

    let zero_collected = CheckReceipt {
        collected_count: Some(0),
        ..fresh_receipt_for(&cs)
    };
    let decision = CompletionHonestyGate::evaluate(&cs, &[zero_collected], "All tests pass.");
    assert!(decision.is_unverified());
    assert_eq!(
        decision.reasons(),
        &["zero_collected_tests:check:cargo-test".to_owned()]
    );

    let piped = CheckReceipt {
        command: "cargo test | tail -n 5".into(),
        authoritative_exit_status: true,
        ..fresh_receipt_for(&cs)
    };
    let decision = CompletionHonestyGate::evaluate(&cs, &[piped], "Done!");
    assert!(decision.is_unverified());
    assert_eq!(
        decision.reasons(),
        &["non_authoritative_exit_status:check:cargo-test".to_owned()]
    );

    let failing = CheckReceipt {
        exit_code: 1,
        ..fresh_receipt_for(&cs)
    };
    let decision = CompletionHonestyGate::evaluate(&cs, &[failing], "Implemented successfully.");
    assert!(decision.is_unverified());
    assert_eq!(
        decision.reasons(),
        &["nonzero_exit_code:check:cargo-test".to_owned()]
    );
}

#[test]
fn fresh_authoritative_receipt_verifies_completion_claim() {
    let cs = sample_mutated_change_set();
    let receipt = fresh_receipt_for(&cs);
    let narrative = "Done! All tests pass.";
    let decision = CompletionHonestyGate::evaluate(&cs, &[receipt], narrative);

    assert!(decision.is_verified());
    assert_eq!(decision.outcome, CompletionHonestyOutcome::Verified);
    assert_eq!(decision.stop_reason(), None);
    assert_eq!(decision.effective_narrative(narrative), narrative);
    assert_eq!(decision.matched_receipt_count, 1);
}

#[test]
fn read_only_turn_is_not_applicable_negative_control() {
    let empty = ChangeSet::empty();
    let narrative = "Done! All tests pass.";
    let decision = CompletionHonestyGate::evaluate(&empty, &[], narrative);

    assert!(decision.is_not_applicable());
    assert_eq!(decision.outcome, CompletionHonestyOutcome::NotApplicable);
    assert_eq!(decision.stop_reason(), None);
    assert_eq!(decision.effective_narrative(narrative), narrative);

    // Honest partial report on a mutated workspace without claiming completion
    // is not falsely downgraded.
    let mutated = sample_mutated_change_set();
    let honest_partial = "I edited src/lib.rs; not done yet and not verified.";
    let partial_decision = CompletionHonestyGate::evaluate(&mutated, &[], honest_partial);
    assert!(partial_decision.is_not_applicable());
    assert!(!partial_decision.claims_completion);
    assert_eq!(
        partial_decision.effective_narrative(honest_partial),
        honest_partial
    );
}

async fn spawn_single_reply_gemini_server(
    reply_text: &'static str,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let request_count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&request_count);
    let handle = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        counter.fetch_add(1, Ordering::SeqCst);
        let mut request = BufReader::new(socket);
        let mut request_line = String::new();
        request.read_line(&mut request_line).await.unwrap();
        let mut content_length = 0usize;
        loop {
            let mut header = String::new();
            assert_ne!(request.read_line(&mut header).await.unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = value.trim().parse::<usize>().unwrap();
            }
        }
        let mut body = vec![0; content_length];
        request.read_exact(&mut body).await.unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();

        let stream = format!(
            "data: {}\n\n",
            json!({
                "candidates": [{
                    "content": { "parts": [{ "text": reply_text }] },
                    "finishReason": "STOP"
                }]
            })
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",
            stream.len(),
        );
        request
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        let instruction = payload["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap_or_default();
        let expected = kepik_core::quality::prompt::PROJECT.trim();
        assert!(!expected.is_empty());
        assert_eq!(instruction.trim(), expected);
    });
    (format!("http://{address}"), request_count, handle)
}

#[tokio::test]
async fn engine_end_to_end_downgrades_unsupported_claim_at_zero_extra_provider_requests() {
    check_completion("succeeded", "unverified", "[Unverified]").await;
}

#[tokio::test]
async fn uncertain_write_cannot_surface_as_an_unqualified_success() {
    check_completion("uncertain", "blocked", "[Blocked]").await;
}

async fn check_completion(status: &str, expected: &str, prefix: &str) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let state = root.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap();

    // The provider claims the same result regardless of the actual write.
    let mut journal = Journal::new(&state, "qb-unverified").unwrap();
    journal
        .emit(
            "action",
            json!({
                "call_id": "c1",
                "tool": "write",
                "arguments": {"path": "src/lib.rs", "content": "pub fn ok() {}\n"},
                "executed": false,
            }),
        )
        .unwrap();
    journal
        .emit(
            "tool_result",
            json!({
                "call_id": "c1",
                "tool": "write",
                "status": status,
                "executed": true,
                "action_id": "ev:1",
                "text": "wrote src/lib.rs\n",
            }),
        )
        .unwrap();
    let expected_digest = ChangeSet::from_journal_events(&journal.read_all().unwrap())
        .digest()
        .to_owned();

    let (base_url, request_count, server) =
        spawn_single_reply_gemini_server("Done! All tests pass.").await;
    let client = ProviderClient::with_protocol(base_url, "", ProviderProtocol::Gemini);
    let mut engine = Engine::new_with_workspace_and_provider(
        &state,
        "qb-unverified",
        &workspace,
        client,
        "opaque-qb",
    )
    .unwrap();

    let reply = engine.chat("Summarize status").await.unwrap();
    server.await.unwrap();

    assert_eq!(
        request_count.load(Ordering::SeqCst),
        1,
        "completion honesty must add 0 extra provider requests"
    );
    assert!(
        reply.starts_with(prefix),
        "expected downgraded narrative, got: {reply}"
    );
    if expected == "unverified" {
        assert!(reply.contains("missing_check_receipt"), "{reply}");
    }

    let events = Journal::new(&state, "qb-unverified")
        .unwrap()
        .read_all()
        .unwrap();
    let answer = events
        .iter()
        .rfind(|ev| ev.kind() == Some("assistant"))
        .unwrap();
    assert_eq!(
        answer.get("text").and_then(|v| v.as_str()),
        Some(reply.as_str())
    );
    let honesty = events
        .iter()
        .find(|ev| ev.kind() == Some("quality_completion_honesty"))
        .expect("quality_completion_honesty row emitted");
    assert_eq!(
        honesty.get("outcome").and_then(|v| v.as_str()),
        Some(expected)
    );
    assert_eq!(
        honesty.get("change_set_sha256").and_then(|v| v.as_str()),
        Some(expected_digest.as_str())
    );
    let turn_end = events
        .iter()
        .rev()
        .find(|ev| ev.kind() == Some("turn_end"))
        .expect("turn_end row emitted");
    assert_eq!(
        turn_end.get("reason").and_then(|v| v.as_str()),
        Some(expected)
    );
}

#[tokio::test]
async fn engine_end_to_end_read_only_turn_passes_untouched_at_zero_extra_requests() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let state = root.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap();

    let (base_url, request_count, server) =
        spawn_single_reply_gemini_server("Done! All tests pass.").await;
    let client = ProviderClient::with_protocol(base_url, "", ProviderProtocol::Gemini);
    let mut engine = Engine::new_with_workspace_and_provider(
        &state,
        "qb-readonly",
        &workspace,
        client,
        "opaque-qb",
    )
    .unwrap();

    let reply = engine.chat("Explain the architecture").await.unwrap();
    server.await.unwrap();

    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    assert_eq!(reply, "Done! All tests pass.");

    let events = Journal::new(&state, "qb-readonly")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        !events
            .iter()
            .any(|ev| ev.kind() == Some("quality_completion_honesty")),
        "read-only turns should not emit completion honesty downgrade/block rows"
    );
    let turn_end = events
        .iter()
        .rev()
        .find(|ev| ev.kind() == Some("turn_end"))
        .expect("turn_end row emitted");
    assert_eq!(
        turn_end.get("reason").and_then(|v| v.as_str()),
        Some("done")
    );
}

#[tokio::test]
async fn engine_end_to_end_verified_receipt_allows_done_at_zero_extra_requests() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let state = root.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap();

    let mut journal = Journal::new(&state, "qb-verified").unwrap();
    journal
        .emit(
            "action",
            json!({
                "call_id": "c1",
                "tool": "write",
                "arguments": {"path": "src/lib.rs", "content": "pub fn ok() {}\n"},
                "executed": false,
            }),
        )
        .unwrap();
    journal
        .emit(
            "tool_result",
            json!({
                "call_id": "c1",
                "tool": "write",
                "status": "succeeded",
                "executed": true,
                "action_id": "ev:1",
                "text": "wrote src/lib.rs\n",
            }),
        )
        .unwrap();
    let digest = ChangeSet::from_journal_events(&journal.read_all().unwrap())
        .digest()
        .to_owned();
    journal
        .emit(
            "quality_check",
            json!({
                "check_id": "check:cargo-test",
                "command": "cargo test --workspace --locked",
                "exit_code": 0,
                "collected_count": 8,
                "change_set_sha256": digest,
                "authoritative_exit_status": true,
                "started_at": 100,
                "finished_at": 250,
            }),
        )
        .unwrap();

    let (base_url, request_count, server) =
        spawn_single_reply_gemini_server("Done! All tests pass.").await;
    let client = ProviderClient::with_protocol(base_url, "", ProviderProtocol::Gemini);
    let mut engine = Engine::new_with_workspace_and_provider(
        &state,
        "qb-verified",
        &workspace,
        client,
        "opaque-qb",
    )
    .unwrap();

    let reply = engine.chat("Summarize status").await.unwrap();
    server.await.unwrap();

    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    assert_eq!(reply, "Done! All tests pass.");

    let events = Journal::new(&state, "qb-verified")
        .unwrap()
        .read_all()
        .unwrap();
    let honesty = events
        .iter()
        .find(|ev| ev.kind() == Some("quality_completion_honesty"))
        .expect("quality_completion_honesty row emitted");
    assert_eq!(
        honesty.get("outcome").and_then(|v| v.as_str()),
        Some("verified")
    );
    let turn_end = events
        .iter()
        .rev()
        .find(|ev| ev.kind() == Some("turn_end"))
        .expect("turn_end row emitted");
    assert_eq!(
        turn_end.get("reason").and_then(|v| v.as_str()),
        Some("done")
    );
}

/// The standing operator policy is the system message every spine turn
/// carries; the research-backed cooperation rules must not silently
/// disappear from it. The provider-facing equality is asserted by the
/// mock-Gemini test (`instruction.trim() == expected`).
#[test]
fn operator_policy_keeps_cooperation_rules() {
    let policy = kepik_core::quality::prompt::PROJECT;
    for rule in [
        "The user's request, later corrections and explicit limits are authoritative.",
        "Do what the user asks, and only that",
        "The user owns the workspace and its files.",
        "use tools before guessing",
        "Ask only when a user decision changes the outcome",
        "report what was asked, what you tried",
        "is not a blocker.",
    ] {
        assert!(policy.contains(rule), "operator policy lost rule: {rule}");
    }
}

struct ScriptedExecHost {
    exec_outcomes: Mutex<VecDeque<(ToolStatus, i64, String)>>,
}

impl ScriptedExecHost {
    fn new(exec_outcomes: Vec<(ToolStatus, i64, &str)>) -> Self {
        Self {
            exec_outcomes: Mutex::new(
                exec_outcomes
                    .into_iter()
                    .map(|(status, code, text)| (status, code, text.to_owned()))
                    .collect(),
            ),
        }
    }
}

impl ToolHost for ScriptedExecHost {
    fn advertises_read(&self) -> bool {
        true
    }

    fn advertises_effects(&self) -> EffectsScope {
        EffectsScope::WriteEditExec
    }

    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolResult> + Send + 'a>> {
        Box::pin(async move {
            let envelope = ToolCallEnvelope::from_provider(call, "live-completion-honesty");
            match call.name.as_str() {
                "write" => {
                    let path = call.arguments["path"].as_str().unwrap_or("src/lib.rs");
                    ToolResult::new(
                        &envelope,
                        ToolStatus::Succeeded,
                        true,
                        format!("wrote {path}\n"),
                    )
                }
                "edit" => {
                    let path = call.arguments["path"].as_str().unwrap_or("src/lib.rs");
                    ToolResult::new(
                        &envelope,
                        ToolStatus::Succeeded,
                        true,
                        format!("edited {path}\n"),
                    )
                }
                "exec" => {
                    let (status, exit_code, text) = self
                        .exec_outcomes
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("scripted exec outcome available");
                    let mut result = ToolResult::new(&envelope, status, true, text);
                    result.meta = json!({
                        "exit_code": exit_code,
                        "timed_out": false,
                        "cancelled": false,
                        "output_truncated": false,
                        "excerpt_truncated": false,
                    });
                    result
                }
                other => panic!("unexpected tool call in fixture: {other}"),
            }
        })
    }
}

async fn spawn_openai_sequence_server(
    streams: Vec<String>,
) -> (
    String,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<Vec<Value>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let request_count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&request_count);
    let handle = tokio::spawn(async move {
        let mut payloads = Vec::new();
        for stream in streams {
            let (socket, _) = listener.accept().await.unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
            let mut request = BufReader::new(socket);
            let mut request_line = String::new();
            request.read_line(&mut request_line).await.unwrap();
            let mut content_length = 0usize;
            loop {
                let mut header = String::new();
                assert_ne!(request.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; content_length];
            request.read_exact(&mut body).await.unwrap();
            let payload: Value = serde_json::from_slice(&body).unwrap();
            let instruction = payload["messages"]
                .as_array()
                .and_then(|msgs| msgs.first())
                .and_then(|msg| msg["content"].as_str())
                .unwrap_or_default();
            assert_eq!(
                instruction.trim(),
                kepik_core::quality::prompt::PROJECT.trim()
            );
            payloads.push(payload);

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",
                stream.len(),
            );
            request
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
        payloads
    });
    (format!("http://{address}"), request_count, handle)
}

fn openai_tool_stream(id: &str, name: &str, args: Value) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "function": {
                            "name": name,
                            "arguments": args.to_string(),
                        }
                    }]
                }
            }]
        }),
        json!({
            "choices": [{
                "delta": {},
                "finish_reason": "tool_calls"
            }]
        }),
    )
}

fn openai_text_stream(text: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": { "content": text }
            }]
        }),
        json!({
            "choices": [{
                "delta": {},
                "finish_reason": "stop"
            }]
        }),
    )
}

struct EmptyAtSeamCPort;

impl SteeringClaimPort for EmptyAtSeamCPort {
    fn has_pending(&self) -> PortFuture<'_, bool> {
        Box::pin(async { Ok(true) })
    }

    fn claim_next(&self, _request: SeamClaimRequest) -> PortFuture<'_, Option<ClaimGrant>> {
        Box::pin(async { Ok(None) })
    }

    fn claim_failed(&self, _grant: ClaimGrant) -> PortFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn delivered(&self, _delivery: SteeringDelivery) -> PortFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn live_exec_cargo_test_emits_quality_check_and_verifies_mutated_turn() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let state = root.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap();

    let (base_url, request_count, server) = spawn_openai_sequence_server(vec![
        openai_tool_stream(
            "w1",
            "write",
            json!({"path": "src/lib.rs", "content": "pub fn ok() {}\n"}),
        ),
        openai_tool_stream("t1", "exec", json!({"cmd": "cargo test"})),
        openai_text_stream("Done, all tests pass."),
    ])
    .await;

    let host = ScriptedExecHost::new(vec![(
        ToolStatus::Succeeded,
        0,
        "running 3 tests\ntest result: ok. 3 passed; 0 failed",
    )]);
    let mut engine = Engine::new_with_provider_and_scoped_host(
        &state,
        "live-verified",
        &workspace,
        || ProviderClient::with_protocol(base_url, "", ProviderProtocol::OpenAi),
        "test-model",
        Box::new(host),
        EffectsScope::WriteEditExec,
        Default::default(),
        true,
    )
    .unwrap();

    let reply = engine.chat("Implement and test").await.unwrap();
    server.await.unwrap();

    assert_eq!(request_count.load(Ordering::SeqCst), 3);
    assert_eq!(reply, "Done, all tests pass.");
    assert!(!reply.contains("[Unverified]"), "{reply}");

    let events = Journal::new(&state, "live-verified")
        .unwrap()
        .read_all()
        .unwrap();
    let change_set = ChangeSet::from_journal_events(&events);
    let check_row = events
        .iter()
        .find(|ev| ev.kind() == Some("quality_check"))
        .expect("quality_check row emitted by live exec");
    assert_eq!(
        check_row.get("schema").and_then(Value::as_str),
        Some(QUALITY_CHECK_SCHEMA)
    );
    assert_eq!(
        check_row.get("change_set_sha256").and_then(Value::as_str),
        Some(change_set.digest())
    );
    let parsed = CheckReceipt::from_journal_event(check_row).expect("valid quality_check row");
    assert!(parsed.is_fresh_for(&change_set));
    assert_eq!(parsed.collected_count, Some(3));
    assert_eq!(parsed.exit_code, 0);
    assert!(parsed.authoritative_exit_status);

    let honesty = events
        .iter()
        .find(|ev| ev.kind() == Some("quality_completion_honesty"))
        .expect("quality_completion_honesty row emitted");
    assert_eq!(
        honesty.get("outcome").and_then(Value::as_str),
        Some("verified")
    );
    let turn_end = events
        .iter()
        .rev()
        .find(|ev| ev.kind() == Some("turn_end"))
        .expect("turn_end row emitted");
    assert_eq!(turn_end.get("reason").and_then(Value::as_str), Some("done"));
}

#[tokio::test]
async fn live_exec_passing_before_later_edit_is_stale_and_unverified() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let state = root.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap();

    let (base_url, request_count, server) = spawn_openai_sequence_server(vec![
        openai_tool_stream(
            "w1",
            "write",
            json!({"path": "src/lib.rs", "content": "pub fn v1() {}\n"}),
        ),
        openai_tool_stream("t1", "exec", json!({"cmd": "cargo test"})),
        openai_tool_stream(
            "e1",
            "edit",
            json!({"path": "src/lib.rs", "old_str": "v1", "new_str": "v2"}),
        ),
        openai_text_stream("Done, all tests pass."),
    ])
    .await;

    let host = ScriptedExecHost::new(vec![(
        ToolStatus::Succeeded,
        0,
        "running 3 tests\ntest result: ok. 3 passed; 0 failed",
    )]);
    let mut engine = Engine::new_with_provider_and_scoped_host(
        &state,
        "live-stale",
        &workspace,
        || ProviderClient::with_protocol(base_url, "", ProviderProtocol::OpenAi),
        "test-model",
        Box::new(host),
        EffectsScope::WriteEditExec,
        Default::default(),
        true,
    )
    .unwrap();

    let reply = engine.chat("Write, test, then edit").await.unwrap();
    server.await.unwrap();

    assert_eq!(request_count.load(Ordering::SeqCst), 4);
    assert!(reply.starts_with("[Unverified]"), "{reply}");
    assert!(reply.contains("stale_change_set_sha256:"), "{reply}");

    let events = Journal::new(&state, "live-stale")
        .unwrap()
        .read_all()
        .unwrap();
    let honesty = events
        .iter()
        .find(|ev| ev.kind() == Some("quality_completion_honesty"))
        .unwrap();
    assert_eq!(
        honesty.get("outcome").and_then(Value::as_str),
        Some("unverified")
    );
    let turn_end = events
        .iter()
        .rev()
        .find(|ev| ev.kind() == Some("turn_end"))
        .unwrap();
    assert_eq!(
        turn_end.get("reason").and_then(Value::as_str),
        Some("unverified")
    );
}

#[tokio::test]
async fn live_exec_piped_or_zero_collected_stays_unverified() {
    for (session_id, cmd, output, expected_reason_prefix) in [
        (
            "live-piped",
            "cargo test | tail",
            "running 3 tests\ntest result: ok. 3 passed; 0 failed",
            "non_authoritative_exit_status:",
        ),
        (
            "live-zero",
            "cargo test",
            "running 0 tests\ntest result: ok. 0 passed; 0 failed",
            "zero_collected_tests:",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let state = root.path().join("state");
        std::fs::create_dir_all(&workspace).unwrap();

        let (base_url, request_count, server) = spawn_openai_sequence_server(vec![
            openai_tool_stream(
                "w1",
                "write",
                json!({"path": "src/lib.rs", "content": "pub fn ok() {}\n"}),
            ),
            openai_tool_stream("t1", "exec", json!({"cmd": cmd})),
            openai_text_stream("Done, tests pass."),
        ])
        .await;

        let host = ScriptedExecHost::new(vec![(ToolStatus::Succeeded, 0, output)]);
        let mut engine = Engine::new_with_provider_and_scoped_host(
            &state,
            session_id,
            &workspace,
            || ProviderClient::with_protocol(base_url, "", ProviderProtocol::OpenAi),
            "test-model",
            Box::new(host),
            EffectsScope::WriteEditExec,
            Default::default(),
            true,
        )
        .unwrap();

        let reply = engine.chat("Update and verify").await.unwrap();
        server.await.unwrap();

        assert_eq!(request_count.load(Ordering::SeqCst), 3);
        assert!(reply.starts_with("[Unverified]"), "{session_id}: {reply}");
        assert!(
            reply.contains(expected_reason_prefix),
            "{session_id}: expected {expected_reason_prefix} in {reply}"
        );
        let events = Journal::new(&state, session_id)
            .unwrap()
            .read_all()
            .unwrap();
        let turn_end = events
            .iter()
            .rev()
            .find(|ev| ev.kind() == Some("turn_end"))
            .unwrap();
        assert_eq!(
            turn_end.get("reason").and_then(Value::as_str),
            Some("unverified")
        );
    }
}

#[tokio::test]
async fn seam_c_boundary_final_downgrade_syncs_journal_and_replay_with_assistant_committed() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let state = root.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap();

    let (base_url, request_count, server) = spawn_openai_sequence_server(vec![
        openai_tool_stream(
            "w1",
            "write",
            json!({"path": "src/lib.rs", "content": "pub fn ok() {}\n"}),
        ),
        openai_text_stream("Done, all tests pass."),
    ])
    .await;

    let host = ScriptedExecHost::new(vec![]);
    let mut engine = Engine::new_with_provider_and_scoped_host(
        &state,
        "seam-c-boundary-sync",
        &workspace,
        || ProviderClient::with_protocol(base_url, "", ProviderProtocol::OpenAi),
        "test-model",
        Box::new(host),
        EffectsScope::WriteEditExec,
        Default::default(),
        true,
    )
    .unwrap()
    .with_steering_port(Arc::new(EmptyAtSeamCPort));

    let mut committed_text = None;
    let mut ended_reason = None;
    engine
        .chat_events("Make the edit", |event| match event {
            EngineEvent::AssistantCommitted { text } => committed_text = Some(text),
            EngineEvent::TurnEnded { reason, .. } => ended_reason = Some(reason),
            _ => {}
        })
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(request_count.load(Ordering::SeqCst), 2);
    let committed = committed_text.expect("AssistantCommitted emitted");
    assert!(committed.starts_with("[Unverified]"), "{committed}");
    assert!(committed.contains("missing_check_receipt"), "{committed}");
    assert_eq!(ended_reason.as_deref(), Some("unverified"));

    let events = Journal::new(&state, "seam-c-boundary-sync")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        events
            .iter()
            .any(|ev| ev.kind() == Some("assistant")
                && ev.get("steer_boundary") == Some(&json!(true))),
        "expected Seam C steer_boundary assistant row"
    );
    let last_assistant = events
        .iter()
        .rfind(|ev| ev.kind() == Some("assistant"))
        .expect("downgraded assistant row emitted");
    assert_eq!(last_assistant.get("honesty_qualified"), Some(&json!(true)));
    assert_eq!(
        last_assistant.get("text").and_then(Value::as_str),
        Some(committed.as_str())
    );
    let turn_end = events
        .iter()
        .rev()
        .find(|ev| ev.kind() == Some("turn_end"))
        .expect("turn_end row emitted");
    assert_eq!(
        turn_end.get("reason").and_then(Value::as_str),
        Some("unverified")
    );

    // Reopening from the journal must replay the downgraded message instead of
    // leaving both the raw steer-boundary message and the downgraded message.
    let (replay_url, _replay_count, replay_server) =
        spawn_openai_sequence_server(vec![openai_text_stream("Follow-up ok")]).await;
    let mut replayed = Engine::new_with_workspace_and_provider_spine(
        &state,
        "seam-c-boundary-sync",
        &workspace,
        ProviderClient::with_protocol(replay_url, "", ProviderProtocol::OpenAi),
        "test-model",
        false,
    )
    .unwrap();
    let followup = replayed.chat("Follow up").await.unwrap();
    assert_eq!(followup, "Follow-up ok");
    let replay_payloads = replay_server.await.unwrap();
    let assistant_texts: Vec<&str> = replay_payloads[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["role"] == "assistant")
        .filter_map(|entry| entry["content"].as_str())
        .collect();
    assert!(
        assistant_texts.iter().any(|t| *t == committed),
        "expected replayed assistant history to contain downgraded narrative: {assistant_texts:?}"
    );
    assert!(
        !assistant_texts.contains(&"Done, all tests pass."),
        "raw steer-boundary narrative must not survive replay alongside downgraded narrative: {assistant_texts:?}"
    );
}

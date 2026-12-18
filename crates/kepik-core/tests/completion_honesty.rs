use kepik_core::engine::Engine;
use kepik_core::journal::Journal;
use kepik_core::provider::{ProviderClient, ProviderProtocol};
use kepik_core::quality::{
    ChangeSet, CheckReceipt, CompletionHonestyGate, CompletionHonestyOutcome, MutationKind,
    MutationReceipt,
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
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
        let expected = include_str!("../src/engine/project_instructions.md").trim();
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
    let policy = include_str!("../src/engine/project_instructions.md");
    for rule in [
        "The user's request, later corrections and explicit limits are authoritative.",
        "Do what the user asks, and only that",
        "The user owns the workspace and its files.",
        "Use tools first.",
        "Ask only when the request is critically underspecified",
        "report briefly: what was asked, what you tried",
        "is not a blocker.",
    ] {
        assert!(policy.contains(rule), "operator policy lost rule: {rule}");
    }
}

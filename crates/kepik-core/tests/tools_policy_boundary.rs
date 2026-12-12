//! T2/T3 tool policy and runtime boundary regressions.
//!
//! These tests pin the decision order of the policy engine, the durability of
//! approval timeouts, and the idempotence of durable receipts. They live
//! outside `runtime.rs` (shared) and exercise only the public tool API.

use kepik_core::journal::Journal;
use kepik_core::tools::receipt::DurableCallState;
use kepik_core::tools::ToolCallEnvelope;
use kepik_core::tools::{
    ApprovalBroker, ApprovalDecision, ApprovalWait, PolicyContext, PolicyDecision, PolicyEngine,
    ReceiptLedger, ToolHost,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;

fn envelope(tool: &str, arguments: serde_json::Value) -> ToolCallEnvelope {
    ToolCallEnvelope {
        protocol: "kepik.tool.v1".into(),
        call_id: "call-1".into(),
        session_id: "session".into(),
        tool: tool.into(),
        arguments,
        turn_start_event: None,
        deadline_ms: None,
        parent_call_id: None,
        extra: BTreeMap::new().into_iter().collect(),
    }
}

fn rooted() -> PolicyContext {
    PolicyContext {
        workspace_root: Some(PathBuf::from("/workspace")),
        ..PolicyContext::default()
    }
}

// ---------------------------------------------------------------------------
// Policy precedence
// ---------------------------------------------------------------------------

#[test]
fn readonly_rejection_precedes_any_approval_prompt() {
    // Policy order is readonly reject -> capability check -> approval. A
    // readonly context must never hand a mutation to an approval waiter, even
    // when workspace_write is granted.
    let policy = PolicyEngine;
    for tool in ["write", "edit"] {
        let context = PolicyContext {
            readonly: true,
            workspace_write: true,
            ..PolicyContext::default()
        };
        let decision = policy.evaluate(&envelope(tool, json!({"path": "a"})), context);
        match decision {
            PolicyDecision::Reject { error_kind, .. } => {
                assert_eq!(error_kind, kepik_core::tools::ToolErrorKind::Permission);
            }
            other => panic!("{tool} in readonly mode must be rejected, got {other:?}"),
        }
    }
}

#[test]
fn process_execution_rejection_precedes_network_checks() {
    // A readonly exec with net=true must fail on readonly, not block on
    // network capabilities that the readonly context also lacks.
    let policy = PolicyEngine;
    let decision = policy.evaluate(
        &envelope("exec", json!({"cmd": "curl", "net": true})),
        PolicyContext {
            readonly: true,
            ..PolicyContext::default()
        },
    );
    match decision {
        PolicyDecision::Reject { reason, .. } => {
            assert!(
                reason.contains("readonly"),
                "rejection should name readonly, got: {reason}"
            );
        }
        other => panic!("readonly exec must be rejected, got {other:?}"),
    }
}

#[test]
fn rooted_path_guard_runs_before_the_read_capability_grant() {
    // With a workspace root present, an escaping path is rejected even though
    // workspace_read is granted. Absolute paths and both separators are
    // covered so the check cannot regress to one platform's spelling.
    let policy = PolicyEngine;
    for path in [
        "/etc/passwd",
        "../outside",
        "a/../../outside",
        "a\\..\\..\\outside",
    ] {
        let decision = policy.evaluate(&envelope("read", json!({"path": path})), rooted());
        assert!(
            matches!(decision, PolicyDecision::Reject { .. }),
            "path {path} must be rejected, got {decision:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Slice 1.1: read-only workspace discovery (`glob`, `grep`, `list_dir`)
// ---------------------------------------------------------------------------

#[test]
fn discovery_tools_ride_with_read_in_every_policy_context() {
    // Same admission as `read`: allowed with the default (read-granted)
    // context, refused without the read capability, in both scope shapes.
    let policy = PolicyEngine;
    for tool in ["glob", "grep", "list_dir"] {
        assert_eq!(
            policy.evaluate(&envelope(tool, json!({})), PolicyContext::default()),
            PolicyDecision::Allow,
            "{tool} with a default (read) context must be allowed"
        );
        assert_eq!(
            policy.evaluate(&envelope(tool, json!({"path": "src"})), rooted()),
            PolicyDecision::Allow,
            "{tool} under a rooted context must be allowed"
        );
        let no_read = PolicyContext {
            workspace_read: false,
            ..PolicyContext::default()
        };
        assert!(
            matches!(
                policy.evaluate(&envelope(tool, json!({})), no_read),
                PolicyDecision::Reject { .. }
            ),
            "{tool} must be refused when workspace read is not granted"
        );
    }
}

#[test]
fn discovery_paths_reject_absolute_and_parent_traversal() {
    // Negative controls first: the discovery family inherits the rooted
    // relative-path guard, so an escaping path is rejected before any
    // capability or approval is consulted.
    let policy = PolicyEngine;
    for tool in ["glob", "grep", "list_dir"] {
        for path in ["/etc", "../outside", "a/../../outside", "a\\..\\outside"] {
            let decision = policy.evaluate(
                &envelope(tool, json!({"path": path})),
                PolicyContext {
                    workspace_root: Some(PathBuf::from("/workspace")),
                    ..PolicyContext::default()
                },
            );
            assert!(
                matches!(decision, PolicyDecision::Reject { .. }),
                "{tool} {path:?} must be rejected, got {decision:?}"
            );
        }
    }
}

#[test]
fn scope_admission_covers_the_read_only_discovery_family_in_both_scopes() {
    use kepik_core::tools::registry::{builtin_descriptor, EffectsScope};
    use kepik_core::tools::ToolEffect;
    for name in ["glob", "grep", "list_dir"] {
        let descriptor = builtin_descriptor(name).expect("registered descriptor");
        assert_eq!(descriptor.effect, ToolEffect::ReadOnly);
        assert!(descriptor.available, "{name} must ship as available");
        assert!(!descriptor.approval_required, "{name} needs no approval");
        assert!(
            EffectsScope::None.admits(&descriptor),
            "the read-only scope must admit {name}"
        );
        assert!(
            EffectsScope::WriteEdit.admits(&descriptor),
            "the write-edit scope must admit {name}"
        );
        assert!(
            EffectsScope::None.admits_name(name),
            "{name} by name (None)"
        );
        assert!(
            EffectsScope::WriteEdit.admits_name(name),
            "{name} by name (WriteEdit)"
        );
    }
    // The closed set stays closed: process/network families are not admitted
    // through the same widening.
    for name in ["exec", "proc", "fetch"] {
        let descriptor = builtin_descriptor(name).expect("registered descriptor");
        assert!(!EffectsScope::None.admits(&descriptor), "{name} in None");
        assert!(!EffectsScope::None.admits_name(name), "{name} by name");
    }
}

#[test]
fn filesystem_paths_are_rejected_before_approval_or_capability_grants() {
    let policy = PolicyEngine;
    for tool in ["read", "edit", "write"] {
        for path in [
            "/outside",
            "../outside",
            "a/../outside",
            "a\\..\\outside",
            "",
            "bad\0path",
        ] {
            for workspace_root in [None, Some(PathBuf::from("workspace"))] {
                let decision = policy.evaluate(
                    &envelope(tool, json!({"path": path})),
                    PolicyContext {
                        workspace_root,
                        workspace_write: true,
                        ..PolicyContext::default()
                    },
                );
                assert!(
                    matches!(decision, PolicyDecision::Reject { .. }),
                    "{tool} {path:?}: {decision:?}"
                );
            }
        }
    }
}

#[test]
fn readonly_refuses_process_kill_but_allows_handle_observation() {
    for op in ["status", "logs", "kill"] {
        let decision = PolicyEngine.evaluate(
            &envelope("proc", json!({"op": op, "handle": "proc-1"})),
            PolicyContext {
                readonly: true,
                ..PolicyContext::default()
            },
        );
        if op == "kill" {
            assert!(matches!(decision, PolicyDecision::Reject { .. }));
        } else {
            assert_eq!(decision, PolicyDecision::Allow);
        }
    }
}

#[test]
fn network_execution_requires_both_the_flag_and_a_named_host() {
    let policy = PolicyEngine;
    let with_flag_no_host = PolicyContext {
        network: true,
        ..PolicyContext::default()
    };
    assert!(matches!(
        policy.evaluate(
            &envelope("exec", json!({"cmd": "curl", "net": true})),
            with_flag_no_host
        ),
        PolicyDecision::Reject { .. }
    ));
    let with_flag_and_host = PolicyContext {
        network: true,
        network_hosts: vec!["example.com".into()],
        ..PolicyContext::default()
    };
    assert!(matches!(
        policy.evaluate(
            &envelope("exec", json!({"cmd": "curl", "net": true})),
            with_flag_and_host
        ),
        PolicyDecision::RequireApproval { .. }
    ));
    // net=false must not consult the host capability.
    assert!(matches!(
        policy.evaluate(
            &envelope("exec", json!({"cmd": "echo"})),
            PolicyContext::default()
        ),
        PolicyDecision::RequireApproval { .. }
    ));
}

#[test]
fn proc_kill_is_allowed_without_a_process_capability() {
    // Current contract: handle control is allow-listed because it acts only on
    // a session-owned handle. Pin it so a future tightening is deliberate.
    let policy = PolicyEngine;
    assert_eq!(
        policy.evaluate(
            &envelope("proc", json!({"op": "kill", "handle": "proc-1"})),
            PolicyContext::default()
        ),
        PolicyDecision::Allow
    );
    assert!(matches!(
        policy.evaluate(
            &envelope("proc", json!({"op": "unknown", "handle": "proc-1"})),
            PolicyContext::default()
        ),
        PolicyDecision::Reject { .. }
    ));
}

#[test]
fn unregistered_tool_and_unaliased_names_fail_closed() {
    let policy = PolicyEngine;
    for tool in ["READ", "read ", "read_alias", "shell_escape", ""] {
        assert!(
            matches!(
                policy.evaluate(&envelope(tool, json!({})), PolicyContext::default()),
                PolicyDecision::Reject { .. }
            ),
            "tool {tool:?} must be rejected"
        );
    }
}

// ---------------------------------------------------------------------------
// Approval timeout durability
// ---------------------------------------------------------------------------

fn broker() -> (ApprovalBroker, Arc<Mutex<Journal>>, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
    (ApprovalBroker::new(journal.clone()), journal, dir)
}

fn kinds(journal: &Arc<Mutex<Journal>>) -> Vec<String> {
    journal
        .lock()
        .unwrap()
        .read_all()
        .unwrap()
        .into_iter()
        .filter_map(|event| event.kind().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn approval_timeout_is_durable_and_gives_up_the_waiter() {
    let (broker, journal, _dir) = broker();
    let decision = broker
        .request_and_wait(
            "call-timeout",
            "workspace:rw",
            "sha256:fp",
            "edit a.txt",
            None,
            Duration::from_millis(5),
        )
        .await
        .unwrap();
    assert_eq!(decision, ApprovalDecision::Orphaned);
    assert!(broker.pending().is_empty());
    assert_eq!(kinds(&journal), vec!["approve_request", "approve_response"]);
    let events = journal.lock().unwrap().read_all().unwrap();
    assert_eq!(events[1].get("decision"), Some(&json!("orphaned")));
    // The response names the call and fingerprint so replay can attribute it.
    assert_eq!(events[1].get("call_id"), Some(&json!("call-timeout")));
    assert_eq!(events[1].get("fingerprint"), Some(&json!("sha256:fp")));
}

#[tokio::test(flavor = "current_thread")]
async fn response_after_the_recorded_deadline_is_refused_as_orphaned() {
    // On the current-thread scheduler, block after the request becomes visible.
    // The recorded wall-clock deadline passes before Tokio can poll the sleep
    // branch. `respond` must enforce expires_at_ms itself; otherwise an operator
    // click can be accepted after expiry.
    let (broker, journal, _dir) = broker();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_and_wait(
                "call-expired",
                "workspace:rw",
                "sha256:fp",
                "edit expired.txt",
                None,
                Duration::from_millis(5),
            )
            .await
            .unwrap()
    });
    let request = loop {
        if let Some(request) = broker.pending().first() {
            break request.clone();
        }
        tokio::task::yield_now().await;
    };
    std::thread::sleep(Duration::from_millis(10));
    assert!(broker
        .respond(&request.approval_id, ApprovalDecision::Allow)
        .unwrap());
    assert_eq!(task.await.unwrap(), ApprovalDecision::Orphaned);
    let events = journal.lock().unwrap().read_all().unwrap();
    assert_eq!(events[1].get("decision"), Some(&json!("orphaned")));
}

#[tokio::test]
async fn late_response_after_timeout_is_refused_without_a_second_event() {
    // After expiry the request is removed. A late operator click must return
    // `false` and must not append a second response for an expired request.
    let (broker, journal, _dir) = broker();
    let decision = broker
        .request_and_wait(
            "call-late",
            "workspace:rw",
            "sha256:fp",
            "edit a.txt",
            None,
            Duration::from_millis(5),
        )
        .await
        .unwrap();
    assert_eq!(decision, ApprovalDecision::Orphaned);
    let events = journal.lock().unwrap().read_all().unwrap();
    let approval_id = events[0].get("approval_id").unwrap().as_str().unwrap();
    assert!(!broker
        .respond(approval_id, ApprovalDecision::Allow)
        .unwrap());
    assert_eq!(kinds(&journal), vec!["approve_request", "approve_response"]);
}

#[tokio::test]
async fn approval_request_is_durable_before_the_waiter_is_visible() {
    // The request event must precede any response for the same approval id, so
    // a crash between the two leaves a recoverable prompt rather than a
    // response to nothing.
    let (broker, journal, _dir) = broker();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_and_wait(
                "call-order",
                "workspace:rw",
                "sha256:fp",
                "edit a.txt",
                None,
                Duration::from_secs(2),
            )
            .await
            .unwrap()
    });
    for _ in 0..50 {
        if let Some(request) = broker.pending().first() {
            assert!(broker
                .respond(&request.approval_id, ApprovalDecision::Allow)
                .unwrap());
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(task.await.unwrap(), ApprovalDecision::Allow);
    assert_eq!(kinds(&journal), vec!["approve_request", "approve_response"]);
}

#[tokio::test]
async fn cancellation_of_a_pending_approval_is_recorded_once() {
    let (broker, journal, _dir) = broker();
    let cancellation = kepik_core::cancellation::TurnCancellation::default();
    let cancelled = cancellation.clone();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_and_wait_cancellable(
                "call-cancel",
                "workspace:rw",
                "sha256:fp",
                "edit c.txt",
                None,
                ApprovalWait {
                    timeout: Duration::from_secs(30),
                    cancellation: &cancellation,
                },
            )
            .await
            .unwrap()
    });
    for _ in 0..50 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(broker.pending().len(), 1);
    assert!(cancelled.cancel());
    assert_eq!(task.await.unwrap(), ApprovalDecision::Cancelled);
    assert!(broker.pending().is_empty());
    assert_eq!(kinds(&journal), vec!["approve_request", "approve_response"]);
    let events = journal.lock().unwrap().read_all().unwrap();
    assert_eq!(events[1].get("decision"), Some(&json!("cancelled")));
}

// ---------------------------------------------------------------------------
// Receipt idempotence
// ---------------------------------------------------------------------------

fn ledger() -> (ReceiptLedger, Arc<Mutex<Journal>>, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
    (ReceiptLedger::new(journal.clone()), journal, dir)
}

#[test]
fn one_action_one_result_settles_the_call() {
    let (ledger, _journal, _dir) = ledger();
    let call = envelope("read", json!({"path": "a.txt"}));
    assert_eq!(
        ledger.recover_call(&call).unwrap(),
        DurableCallState::NotSeen
    );
    let action_id = ledger.action(&call, "allow").unwrap();
    assert!(matches!(
        ledger.recover_call(&call).unwrap(),
        DurableCallState::InDoubt { .. }
    ));
    let result = kepik_core::tools::ToolResult::new(
        &call,
        kepik_core::tools::ToolStatus::Succeeded,
        true,
        "ok".into(),
    );
    ledger.result(&result, &action_id).unwrap();
    assert!(matches!(
        ledger.recover_call(&call).unwrap(),
        DurableCallState::Completed(_)
    ));
}

#[test]
fn duplicate_action_for_the_same_call_is_flagged_in_doubt() {
    // A second action for one call id means an effect may have started twice.
    // It must never be reported as a clean completion even with identical
    // arguments.
    let (ledger, _journal, _dir) = ledger();
    let call = envelope("write", json!({"path": "a.txt", "content": "x"}));
    let first = ledger.action(&call, "allow").unwrap();
    let second = ledger.action(&call, "allow").unwrap();
    assert_ne!(first, second);
    assert!(matches!(
        ledger.recover_call(&call).unwrap(),
        DurableCallState::InDoubt { .. }
    ));
}

#[test]
fn duplicate_result_after_completion_is_flagged_in_doubt() {
    let (ledger, _journal, _dir) = ledger();
    let call = envelope("read", json!({"path": "a.txt"}));
    let action_id = ledger.action(&call, "allow").unwrap();
    let result = kepik_core::tools::ToolResult::new(
        &call,
        kepik_core::tools::ToolStatus::Succeeded,
        true,
        "ok".into(),
    );
    ledger.result(&result, &action_id).unwrap();
    ledger.result(&result, &action_id).unwrap();
    assert!(matches!(
        ledger.recover_call(&call).unwrap(),
        DurableCallState::InDoubt { .. }
    ));
}

#[test]
fn executed_result_without_an_action_cannot_settle_a_call() {
    let (ledger, _journal, _dir) = ledger();
    let call = envelope("read", json!({"path": "a.txt"}));
    let result = kepik_core::tools::ToolResult::new(
        &call,
        kepik_core::tools::ToolStatus::Succeeded,
        true,
        "ok".into(),
    );
    ledger.result_without_action(&result).unwrap();
    assert!(matches!(
        ledger.recover_call(&call).unwrap(),
        DurableCallState::InDoubt { .. }
    ));
}

#[test]
fn not_executed_result_without_an_action_settles_only_with_matching_arguments() {
    let (ledger, _journal, _dir) = ledger();
    let call = envelope("read", json!({"path": "a.txt"}));
    let mut cancelled = kepik_core::tools::ToolResult::new(
        &call,
        kepik_core::tools::ToolStatus::Aborted,
        false,
        "cancelled".into(),
    );
    // RuntimeToolHost attaches the fingerprint before persisting actionless receipts.
    cancelled.meta = json!({"args_hash": call.fingerprint()});
    ledger.result_without_action(&cancelled).unwrap();
    assert!(matches!(
        ledger.recover_call(&call).unwrap(),
        DurableCallState::Completed(_)
    ));
    // Same call id, different arguments: the not-executed receipt cannot vouch
    // for this invocation.
    let changed = envelope("read", json!({"path": "b.txt"}));
    assert!(matches!(
        ledger.recover_call(&changed).unwrap(),
        DurableCallState::InDoubt { .. }
    ));
}

// ---------------------------------------------------------------------------
// Slice 1.1: end-to-end dispatch through the public RuntimeToolHost API.
// ---------------------------------------------------------------------------

/// Provider-shaped call, mirroring the m6_scope harness helper.
fn provider_call(name: &str, arguments: serde_json::Value) -> kepik_core::provider::ToolCall {
    // The call id must be unique per invocation: the receipt ledger treats a
    // reused id with different arguments as an in-doubt call-id conflict, not
    // a fresh dispatch.
    use std::sync::atomic::{AtomicU64, Ordering};
    static CALL_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = CALL_SEQ.fetch_add(1, Ordering::Relaxed);
    kepik_core::provider::ToolCall {
        id: format!("call-discovery-{seq}-{name}"),
        name: name.into(),
        arguments,
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    }
}

/// The discovery family dispatches end-to-end with durable receipts and
/// honest meta; escapes are refused without executing; the read-only
/// posture admits the family exactly like `read`.
#[tokio::test]
async fn discovery_dispatch_executes_refuses_escapes_and_rides_the_read_posture() {
    use kepik_core::tools::policy::MutationApproval;
    use kepik_core::tools::registry::EffectsScope;
    use kepik_core::tools::{RuntimeToolHost, ToolStatus};

    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "needle here\n").unwrap();
    let journal = Arc::new(Mutex::new(
        Journal::new(workspace.path().join("kern-home"), "session").unwrap(),
    ));
    let host = RuntimeToolHost::new(journal.clone(), workspace.path(), "session")
        .unwrap()
        .with_effects_scope(EffectsScope::WriteEdit)
        .with_validated_file_arguments()
        .with_context(PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            workspace_root: Some(workspace.path().to_owned()),
            ..PolicyContext::default()
        });

    let listing = host.execute(&provider_call("list_dir", json!({}))).await;
    assert_eq!(listing.status, ToolStatus::Succeeded, "{listing:?}");
    assert!(listing.executed);
    assert!(
        listing
            .text
            .lines()
            .any(|line| line.starts_with("a.txt (12 bytes)")),
        "{}",
        listing.text
    );
    assert_eq!(listing.meta["truncated"], json!(false));

    let globbed = host
        .execute(&provider_call("glob", json!({"pattern": "*.txt"})))
        .await;
    assert_eq!(globbed.status, ToolStatus::Succeeded, "{globbed:?}");
    assert_eq!(globbed.text, "a.txt");

    let grepped = host
        .execute(&provider_call("grep", json!({"pattern": "needle"})))
        .await;
    assert_eq!(grepped.status, ToolStatus::Succeeded, "{grepped:?}");
    // The journal under `kern-home` legitimately holds receipt rows quoting
    // the pattern, so the honest assertion is: the fixture file matches first
    // with its line number, and at least one match was found.
    assert_eq!(
        grepped.text.lines().next(),
        Some("a.txt:1:needle here"),
        "{}",
        grepped.text
    );
    assert!(
        grepped.meta["matches"].as_u64().is_some_and(|n| n >= 1),
        "{}",
        grepped.meta
    );

    // Escape refusals: policy rejects path escapes before dispatch
    // (not executed); a traversal-bearing glob pattern is refused inside
    // dispatch after the effect-start boundary (Failed but nothing read
    // outside the root — the pattern names nothing beneath the root).
    for (tool, arguments, expected) in [
        ("list_dir", json!({"path": "/etc"}), ToolStatus::Rejected),
        (
            "list_dir",
            json!({"path": "../outside"}),
            ToolStatus::Rejected,
        ),
        (
            "glob",
            json!({"pattern": "../outside/*.txt"}),
            ToolStatus::Failed,
        ),
        ("grep", json!({"path": "../outside"}), ToolStatus::Rejected),
    ] {
        let refused = host.execute(&provider_call(tool, arguments)).await;
        assert_ne!(refused.status, ToolStatus::Succeeded, "{tool}: {refused:?}");
        assert_eq!(refused.status, expected, "{tool}: {refused:?}");
        if expected == ToolStatus::Rejected {
            assert!(!refused.executed, "{tool} must not execute");
        }
    }

    let read_only = RuntimeToolHost::new(
        Arc::new(Mutex::new(
            Journal::new(workspace.path().join("kern-home-ro"), "ro-session").unwrap(),
        )),
        workspace.path(),
        "ro-session",
    )
    .unwrap()
    .with_read_only_tools();
    let allowed = read_only
        .execute(&provider_call("list_dir", json!({})))
        .await;
    assert_eq!(allowed.status, ToolStatus::Succeeded, "{allowed:?}");
}

/// Sub-agent parity (slice 1.1): a mode=rw child inherits the parent's
/// project grant through exactly the constructor the subagent executor uses
/// (`RuntimeToolHost::for_project`, engine/src/subagent_exec.rs) and can
/// invoke the discovery family against the same rooted workspace without a
/// per-effect approval.
#[tokio::test]
async fn rw_child_host_for_project_admits_the_discovery_family() {
    use kepik_core::tools::{RuntimeToolHost, ToolStatus};

    let workspace = tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("src/lib.rs"), "fn child() {}\n").unwrap();
    let journal = Arc::new(Mutex::new(
        Journal::new(workspace.path().join("kern-home-child"), "child-session").unwrap(),
    ));
    let files = kepik_core::tools::FsTool::new(workspace.path()).unwrap();
    let child_host = RuntimeToolHost::for_project(journal, files, "child-session");

    let listing = child_host
        .execute(&provider_call("list_dir", json!({"path": "src"})))
        .await;
    assert_eq!(listing.status, ToolStatus::Succeeded, "{listing:?}");
    assert_eq!(
        listing.text.lines().collect::<Vec<_>>(),
        vec!["lib.rs (14 bytes)"],
        "{}",
        listing.text
    );

    let globbed = child_host
        .execute(&provider_call("glob", json!({"pattern": "src/*.rs"})))
        .await;
    assert_eq!(globbed.status, ToolStatus::Succeeded, "{globbed:?}");
    assert_eq!(globbed.text, "src/lib.rs");

    // The child host keeps the exact closed scope: a process family is still
    // refused before policy or dispatch.
    let exec = child_host
        .execute(&provider_call("exec", json!({"cmd": "printf not-run"})))
        .await;
    assert_ne!(exec.status, ToolStatus::Succeeded, "{exec:?}");
    assert!(!exec.executed);
}

#[test]
fn action_for_a_different_tool_is_not_matched_to_the_call() {
    let (ledger, _journal, _dir) = ledger();
    let action_call = envelope("write", json!({"path": "a.txt", "content": "x"}));
    ledger.action(&action_call, "allow").unwrap();
    let read_call = envelope("read", json!({"path": "a.txt"}));
    assert!(matches!(
        ledger.recover_call(&read_call).unwrap(),
        DurableCallState::InDoubt { .. }
    ));
}

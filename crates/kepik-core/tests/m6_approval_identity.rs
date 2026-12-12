//! M6 approval identity and recovery regression tests.
use kepik_core::journal::Journal;
use kepik_core::tools::approval::{ApprovalContext, ApprovalRequest};
use kepik_core::tools::policy::ApprovalRules;
use kepik_core::tools::{
    ApprovalBroker, ApprovalDecision, ApprovalError, ApprovalRule, ApprovalWait, PolicyContext,
    PolicyDecision, PolicyEngine, RuntimeToolHost, ToolCallEnvelope,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

fn context() -> ApprovalContext {
    ApprovalContext {
        capability_root: "/work/a".into(),
        network_mode: "isolated".into(),
        network_hosts: vec![],
        sandbox_plan_identity: "sandbox-v1".into(),
        policy_version: "policy-v1".into(),
        tool_schema_version: "tools-v1".into(),
        turn_id: "turn-1".into(),
        attempt: 1,
    }
}

fn broker() -> (ApprovalBroker, Arc<Mutex<Journal>>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
    (
        ApprovalBroker::new_with_session(journal.clone(), Some("session".into())),
        journal,
        dir,
    )
}

fn request() -> ApprovalRequest {
    ApprovalRequest::new("call-1", "workspace:rw", "sha256:call", "edit a.txt", None)
}

#[test]
fn precedence_matrix_never_wins_and_prompt_identifies_rule() {
    let mut rules = ApprovalRules::default();
    rules.insert("workspace:rw", ApprovalRule::Always);
    rules.insert("workspace:rw", ApprovalRule::Never);
    let call = ToolCallEnvelope {
        protocol: "kepik.tool.v1".into(),
        call_id: "c".into(),
        session_id: "s".into(),
        tool: "edit".into(),
        arguments: json!({"path":"a"}),
        turn_start_event: None,
        deadline_ms: None,
        parent_call_id: None,
        extra: BTreeMap::new().into_iter().collect(),
    };
    let policy = PolicyEngine;
    let decision = policy.evaluate_with_rules(&call, PolicyContext::default(), &rules);
    assert!(matches!(decision, PolicyDecision::Reject { reason, .. } if reason.contains("never")));
    let prompt = policy.evaluate_with_rules(
        &call,
        PolicyContext {
            workspace_write: true,
            ..Default::default()
        },
        &ApprovalRules::default(),
    );
    assert!(
        matches!(prompt, PolicyDecision::RequireApproval { description, .. } if description.contains("prompt"))
    );
}

async fn assert_changed_context_refused(changed: ApprovalContext) {
    let (broker, _journal, _dir) = broker();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_bound(
                request(),
                context(),
                ApprovalWait {
                    timeout: Duration::from_secs(5),
                    cancellation: &kepik_core::TurnCancellation::default(),
                },
            )
            .await
    });
    for _ in 0..100 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let pending = broker.pending().pop().unwrap();
    assert!(matches!(
        broker.respond_bound(
            &pending.approval_id,
            ApprovalDecision::Allow,
            pending.context_digest.as_deref().unwrap(),
            &changed
        ),
        Err(ApprovalError::StaleContext)
    ));
    assert!(matches!(
        task.await.unwrap(),
        Ok(ApprovalDecision::Orphaned)
    ));
}

#[tokio::test]
async fn changed_root_network_and_sandbox_are_refused() {
    let mut changed = context();
    changed.capability_root = "/work/b".into();
    assert_changed_context_refused(changed).await;

    let mut changed = context();
    changed.network_mode = "allow".into();
    assert_changed_context_refused(changed).await;

    let mut changed = context();
    changed.sandbox_plan_identity = "sandbox-v2".into();
    assert_changed_context_refused(changed).await;
}

#[tokio::test]
async fn echoed_digest_mismatch_is_refused_as_stale() {
    let (broker, _journal, _dir) = broker();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_bound(
                request(),
                context(),
                ApprovalWait {
                    timeout: Duration::from_secs(5),
                    cancellation: &kepik_core::TurnCancellation::default(),
                },
            )
            .await
    });
    for _ in 0..100 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let pending = broker.pending().pop().unwrap();
    assert!(matches!(
        broker.respond_bound(
            &pending.approval_id,
            ApprovalDecision::Allow,
            "sha256:not-the-recorded-digest",
            &context(),
        ),
        Err(ApprovalError::StaleContext)
    ));
    assert!(matches!(
        task.await.unwrap(),
        Ok(ApprovalDecision::Orphaned)
    ));
}

#[tokio::test]
async fn restart_reconstructs_pending_and_stale_resume_is_orphaned() {
    let (broker, journal, dir) = broker();
    let cancellation = kepik_core::TurnCancellation::default();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_bound(
                request(),
                context(),
                ApprovalWait {
                    timeout: Duration::from_secs(5),
                    cancellation: &cancellation,
                },
            )
            .await
    });
    for _ in 0..100 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let id = broker.pending().pop().unwrap().approval_id;
    let restarted = ApprovalBroker::new_with_session(journal, Some("session".into()));
    assert_eq!(restarted.pending().len(), 1);
    let mut changed = context();
    changed.turn_id = "turn-2".into();
    let no_cancel = kepik_core::TurnCancellation::default();
    assert!(matches!(
        restarted
            .resume_bound(
                &id,
                &changed,
                ApprovalWait {
                    timeout: Duration::from_secs(1),
                    cancellation: &no_cancel
                }
            )
            .await,
        Err(ApprovalError::StaleContext)
    ));
    assert!(matches!(
        task.await.unwrap(),
        Ok(ApprovalDecision::Orphaned)
    ));
    let _ = dir;
}

#[tokio::test]
async fn concurrent_approvers_share_one_durable_response() {
    let (broker, journal, _dir) = broker();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_and_wait("call", "family", "fp", "edit", None, Duration::from_secs(3))
            .await
            .unwrap()
    });
    for _ in 0..100 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let id = broker.pending().pop().unwrap().approval_id.clone();
    let id_b = id.clone();
    let a = broker.clone();
    let b = broker.clone();
    let (ra, rb) = tokio::join!(
        tokio::task::spawn_blocking(move || a.respond(&id, ApprovalDecision::Allow)),
        tokio::task::spawn_blocking(move || b.respond(&id_b, ApprovalDecision::Deny))
    );
    assert!(ra.unwrap().is_ok());
    assert!(rb.unwrap().is_ok());
    assert!(matches!(
        task.await.unwrap(),
        ApprovalDecision::Allow | ApprovalDecision::Deny
    ));
    assert_eq!(
        journal
            .lock()
            .unwrap()
            .read_all()
            .unwrap()
            .iter()
            .filter(|e| e.kind() == Some("approve_response"))
            .count(),
        1
    );
}

#[test]
fn invalid_bound_context_is_refused_before_journal_write() {
    let (broker, journal, _dir) = broker();
    let mut invalid = context();
    invalid.policy_version.clear();
    let cancellation = kepik_core::TurnCancellation::default();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let result = runtime.block_on(broker.request_bound(
        request(),
        invalid,
        ApprovalWait {
            timeout: Duration::from_secs(1),
            cancellation: &cancellation,
        },
    ));
    assert!(matches!(result, Err(ApprovalError::InvalidContext)));
    assert!(journal.lock().unwrap().read_all().unwrap().is_empty());
}

#[test]
fn every_material_field_changes_the_context_digest() {
    let baseline = context().digest();
    let mut mutations = Vec::new();
    let mut c = context();
    c.capability_root = "/work/b".into();
    mutations.push(c.digest());
    let mut c = context();
    c.network_mode = "allow".into();
    mutations.push(c.digest());
    let mut c = context();
    c.network_hosts = vec!["host".into()];
    mutations.push(c.digest());
    let mut c = context();
    c.sandbox_plan_identity = "sandbox-v2".into();
    mutations.push(c.digest());
    let mut c = context();
    c.policy_version = "policy-v2".into();
    mutations.push(c.digest());
    let mut c = context();
    c.tool_schema_version = "tools-v2".into();
    mutations.push(c.digest());
    let mut c = context();
    c.turn_id = "turn-2".into();
    mutations.push(c.digest());
    let mut c = context();
    c.attempt = 2;
    mutations.push(c.digest());
    assert!(mutations.iter().all(|digest| *digest != baseline));
    assert_eq!(context().digest(), context().digest());
}

#[tokio::test]
async fn bound_request_fingerprints_bind_call_context_and_preview() {
    let (broker, journal, _dir) = broker();
    let cancellation = kepik_core::TurnCancellation::default();
    let same = broker
        .request_bound(
            request(),
            context(),
            ApprovalWait {
                timeout: Duration::from_millis(1),
                cancellation: &cancellation,
            },
        )
        .await
        .unwrap();
    let changed = broker
        .request_bound(
            ApprovalRequest::new(
                "call-2",
                "workspace:rw",
                "sha256:call",
                "edit a.txt",
                Some("-old\n+new".into()),
            ),
            context(),
            ApprovalWait {
                timeout: Duration::from_millis(1),
                cancellation: &cancellation,
            },
        )
        .await
        .unwrap();
    assert!(matches!(same, ApprovalDecision::Orphaned));
    assert!(matches!(changed, ApprovalDecision::Orphaned));
    let events = journal.lock().unwrap().read_all().unwrap();
    let requests = events
        .iter()
        .filter(|event| event.kind() == Some("approve_request"))
        .collect::<Vec<_>>();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].get("fingerprint"),
        requests[0].get("fingerprint")
    );
    assert_ne!(
        requests[0].get("fingerprint"),
        requests[1].get("fingerprint")
    );
}

#[tokio::test]
async fn family_decisions_are_durable_across_restart() {
    let (broker, journal, _dir) = broker();
    let cancellation = kepik_core::TurnCancellation::default();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_bound(
                ApprovalRequest::new("call-a", "family:x", "sha256:a", "edit a", None),
                context(),
                ApprovalWait {
                    timeout: Duration::from_secs(5),
                    cancellation: &cancellation,
                },
            )
            .await
    });
    for _ in 0..100 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let pending = broker.pending().pop().unwrap();
    assert!(broker
        .respond_bound(
            &pending.approval_id,
            ApprovalDecision::AllowFamily,
            pending.context_digest.as_deref().unwrap(),
            &context(),
        )
        .unwrap());
    assert!(matches!(
        task.await.unwrap(),
        Ok(ApprovalDecision::AllowFamily)
    ));

    let restarted = ApprovalBroker::new_with_session(journal.clone(), Some("session".into()));
    assert!(restarted.pending().is_empty());
    let no_cancel = kepik_core::TurnCancellation::default();
    let decision = restarted
        .request_bound(
            ApprovalRequest::new("call-b", "family:x", "sha256:b", "edit b", None),
            context(),
            ApprovalWait {
                timeout: Duration::from_secs(5),
                cancellation: &no_cancel,
            },
        )
        .await
        .unwrap();
    assert_eq!(decision, ApprovalDecision::Allow);
}

async fn with_bound_request(
    broker: &ApprovalBroker,
    request: ApprovalRequest,
    context: ApprovalContext,
    on_request: impl FnOnce(&ApprovalRequest),
) -> ApprovalDecision {
    let cancellation = kepik_core::TurnCancellation::default();
    let wait = ApprovalWait {
        timeout: Duration::from_secs(5),
        cancellation: &cancellation,
    };
    let mut requests = broker.subscribe();
    let observe = async {
        let pending = tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .expect("bound request must prompt")
            .unwrap();
        on_request(&pending);
    };
    let (decision, ()) = tokio::join!(broker.request_bound(request, context, wait), observe);
    decision.unwrap()
}

fn reply_bound(
    broker: &ApprovalBroker,
    request: &ApprovalRequest,
    decision: ApprovalDecision,
) -> Result<bool, ApprovalError> {
    broker.respond_bound(
        &request.approval_id,
        decision,
        request.context_digest.as_deref().unwrap(),
        request.context.as_ref().unwrap(),
    )
}

fn per_effect_host(journal: &Arc<Mutex<Journal>>, workspace: &TempDir) -> RuntimeToolHost {
    RuntimeToolHost::new_with_per_effect_approvals(journal.clone(), workspace.path(), "session")
        .unwrap()
}

#[tokio::test]
async fn per_effect_refuses_family_allow_without_consuming_the_bound_request() {
    let (_legacy, journal, _state) = broker();
    let workspace = tempfile::tempdir().unwrap();
    let host = per_effect_host(&journal, &workspace);
    let approvals = host.approvals();
    let decision = with_bound_request(
        &approvals,
        request(),
        host.approval_context("turn-1", 1),
        |pending| {
            assert!(matches!(
                approvals.check_decision_kind(ApprovalDecision::AllowFamily),
                Err(ApprovalError::FamilyGrantDisabled)
            ));
            assert!(matches!(
                reply_bound(&approvals, pending, ApprovalDecision::AllowFamily),
                Err(ApprovalError::FamilyGrantDisabled)
            ));
            assert!(matches!(
                approvals.respond(&pending.approval_id, ApprovalDecision::AllowFamily),
                Err(ApprovalError::FamilyGrantDisabled)
            ));
            assert_eq!(
                approvals.pending().as_slice(),
                std::slice::from_ref(pending)
            );
            assert_eq!(journal.lock().unwrap().read_all().unwrap().len(), 1);
            assert!(reply_bound(&approvals, pending, ApprovalDecision::Allow).unwrap());
        },
    )
    .await;

    assert_eq!(decision, ApprovalDecision::Allow);
    assert!(approvals.pending().is_empty());
    let events = journal.lock().unwrap().read_all().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].kind(), Some("approve_response"));
    assert_eq!(events[1].get("decision"), Some(&json!("allow")));
    assert_eq!(events[1].get("family_rule"), Some(&json!(null)));
}

#[tokio::test]
async fn per_effect_prompts_despite_a_persisted_family_allow() {
    let (legacy, journal, _state) = broker();
    let mut next_context = context();
    assert_eq!(
        with_bound_request(&legacy, request(), next_context.clone(), |pending| {
            assert!(reply_bound(&legacy, pending, ApprovalDecision::AllowFamily).unwrap());
        })
        .await,
        ApprovalDecision::AllowFamily
    );
    next_context.turn_id = "turn-2".into();
    next_context.attempt = 2;

    let workspace = tempfile::tempdir().unwrap();
    let staged = per_effect_host(&journal, &workspace).approvals();
    let second = ApprovalRequest::new(
        "call-2",
        "workspace:rw",
        "sha256:second",
        "edit b.txt",
        None,
    );
    let decision = with_bound_request(&staged, second, next_context.clone(), |pending| {
        assert_eq!(
            pending.description,
            "approval rule prompt for family 'workspace:rw': edit b.txt"
        );
        assert!(reply_bound(&staged, pending, ApprovalDecision::Deny).unwrap());
    })
    .await;
    assert_eq!(decision, ApprovalDecision::Deny);

    // Staged filtering does not change the legacy rule on disk.
    let legacy = ApprovalBroker::new_with_session(journal.clone(), Some("session".into()));
    let cancellation = kepik_core::TurnCancellation::default();
    let third = ApprovalRequest::new("call-3", "workspace:rw", "sha256:third", "edit c.txt", None);
    let decision = legacy
        .request_bound(
            third,
            next_context,
            ApprovalWait {
                timeout: Duration::from_secs(2),
                cancellation: &cancellation,
            },
        )
        .await
        .unwrap();
    assert_eq!(decision, ApprovalDecision::Allow);
    let events = journal.lock().unwrap().read_all().unwrap();
    assert_eq!(events.len(), 6);
    assert_eq!(events[1].get("family_rule"), Some(&json!("always")));
    assert_eq!(events[2].get("rule_fired"), Some(&json!("prompt")));
    assert_eq!(
        events[4].get("description"),
        Some(&json!(
            "approval rule always for family 'workspace:rw': edit c.txt"
        ))
    );
    assert_eq!(events[5].get("rule_fired"), Some(&json!("always")));
}

#[tokio::test]
async fn journal_write_failure_leaves_request_retryable() {
    let (broker, _journal, dir) = broker();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_and_wait("call", "family", "fp", "edit", None, Duration::from_secs(5))
            .await
            .unwrap()
    });
    for _ in 0..100 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let id = broker.pending().pop().unwrap().approval_id;
    let intent = dir
        .path()
        .join("sessions")
        .join("session")
        .join(".restore-intent.json");
    fs::write(&intent, "{}").unwrap();
    assert!(matches!(
        broker.respond(&id, ApprovalDecision::Allow),
        Err(ApprovalError::Journal(_))
    ));
    assert_eq!(broker.pending().len(), 1);
    fs::remove_file(&intent).unwrap();
    assert!(broker.respond(&id, ApprovalDecision::Allow).unwrap());
    assert_eq!(task.await.unwrap(), ApprovalDecision::Allow);
    assert!(broker.pending().is_empty());
}

#[tokio::test]
async fn invalid_journal_request_is_refused_explicitly_on_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
    journal
        .lock()
        .unwrap()
        .emit(
            "approve_request",
            json!({
                "approval_id": "ap_partial", "call_id": "c", "family": "f",
                "fingerprint": "fp", "description": "d", "preview": null,
                "expires_at_ms": 1, "session_id": "session",
                "context_digest": "sha256:stale-bound", "call_fingerprint": "fp",
                "context": {
                    "capability_root": "/work/a", "network_mode": "isolated",
                    "network_hosts": [], "sandbox_plan_identity": "s", "policy_version": "p",
                    "tool_schema_version": "t", "turn_id": "turn-1", "attempt": 1,
                },
            }),
        )
        .unwrap();
    let broker = ApprovalBroker::new_with_session(journal.clone(), Some("session".into()));
    assert!(broker.recovery_error().is_some());
    assert!(broker.pending().is_empty());
    let cancellation = kepik_core::TurnCancellation::default();
    let result = broker
        .request_and_wait("call", "f", "fp", "d", None, Duration::from_millis(1))
        .await;
    assert!(matches!(result, Err(ApprovalError::Recovery(_))));
    let _ = cancellation;
}

#[tokio::test]
async fn restart_recovery_resume_and_grant_succeeds_with_matching_context() {
    let (broker, journal, _dir) = broker();
    let cancellation = kepik_core::TurnCancellation::default();
    let waiting = broker.clone();
    let task = tokio::spawn(async move {
        waiting
            .request_bound(
                ApprovalRequest::new("call-r", "family:r", "sha256:r", "edit r", None),
                context(),
                ApprovalWait {
                    timeout: Duration::from_secs(5),
                    cancellation: &cancellation,
                },
            )
            .await
    });
    for _ in 0..100 {
        if !broker.pending().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let id = broker.pending().pop().unwrap().approval_id;
    task.abort();
    let restarted = ApprovalBroker::new_with_session(journal.clone(), Some("session".into()));
    assert_eq!(restarted.pending().len(), 1);
    let no_cancel = kepik_core::TurnCancellation::default();
    let resume_id = id.clone();
    let resumed = tokio::spawn({
        let restarted = restarted.clone();
        let context = context();
        let no_cancel = no_cancel.clone();
        async move {
            restarted
                .resume_bound(
                    &resume_id,
                    &context,
                    ApprovalWait {
                        timeout: Duration::from_secs(5),
                        cancellation: &no_cancel,
                    },
                )
                .await
        }
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(restarted
        .respond_bound(
            &id,
            ApprovalDecision::Allow,
            context().digest().as_str(),
            &context()
        )
        .unwrap());
    assert!(matches!(
        resumed.await.unwrap(),
        Ok(ApprovalDecision::Allow)
    ));
    assert!(restarted.pending().is_empty());
}

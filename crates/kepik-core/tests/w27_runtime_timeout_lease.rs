//! Runtime receipts and policy enforcement for approval deadlines and territory leases.

use kepik_core::journal::{Journal, JournalEvent};
use kepik_core::provider::ToolCall;
use kepik_core::tools::{
    ApprovalDecision, RuntimeToolHost, ToolErrorKind, ToolHost, ToolResult, ToolStatus,
};
use kepik_types::{TerritoryAccessMode, TerritoryLease};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

const SESSION: &str = "w27-runtime";
const ORIGINAL: &str = "original\n";
const CHANGED: &str = "changed\n";
const MUTATIONS: [&str; 2] = ["write", "edit"];
const TIMEOUT_TEXT: &str =
    "denied by timeout: the approval deadline expired; no effect was executed";

struct Fixture {
    workspace: TempDir,
    state: TempDir,
    journal: Arc<Mutex<Journal>>,
}

impl Fixture {
    fn new() -> Self {
        let state = tempfile::tempdir().unwrap();
        Self {
            workspace: tempfile::tempdir().unwrap(),
            journal: Arc::new(Mutex::new(Journal::new(state.path(), SESSION).unwrap())),
            state,
        }
    }

    fn host(&self) -> RuntimeToolHost {
        RuntimeToolHost::new(self.journal.clone(), self.workspace.path(), SESSION)
            .unwrap()
            .with_bound_approvals()
            .with_approval_timeout(Duration::from_secs(5))
    }

    fn prepare(&self, path: &str) {
        let file = self.workspace.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, ORIGINAL).unwrap();
    }

    fn file(&self, path: impl AsRef<Path>) -> String {
        fs::read_to_string(self.workspace.path().join(path)).unwrap()
    }

    fn events(&self) -> Vec<JournalEvent> {
        Journal::open_existing(self.state.path(), SESSION)
            .unwrap()
            .read_all()
            .unwrap()
    }
}

fn mutation(tool: &str, path: &str) -> ToolCall {
    ToolCall {
        id: format!("call-{tool}"),
        name: tool.into(),
        arguments: match tool {
            "write" => json!({"path": path, "expected": ORIGINAL, "content": CHANGED}),
            "edit" => json!({"path": path, "old_str": ORIGINAL, "new_str": CHANGED}),
            _ => panic!("unsupported test tool {tool}"),
        },
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    }
}

fn lease(mode: TerritoryAccessMode) -> TerritoryLease {
    TerritoryLease::new("child", "leased", mode, 0)
}

fn assert_receipt(events: &[JournalEvent], result: &ToolResult, kinds: &[&str]) {
    let rows: Vec<_> = events
        .iter()
        .filter(|event| event.get("call_id").and_then(|id| id.as_str()) == Some(&result.call_id))
        .collect();
    assert_eq!(
        rows.iter()
            .map(|event| event.kind().unwrap())
            .collect::<Vec<_>>(),
        kinds
    );
    let action = rows
        .iter()
        .find(|event| event.kind() == Some("action"))
        .unwrap();
    let receipt = rows.last().unwrap();
    assert_eq!(receipt.kind(), Some("tool_result"));
    assert_eq!(
        receipt.get("action_id"),
        Some(&json!(format!("ev:{}", action.n().unwrap())))
    );
    assert_eq!(
        result.receipt_id,
        Some(format!("ev:{}", receipt.n().unwrap()))
    );
    assert_eq!(receipt.get("status"), Some(&json!(result.status)));
    assert_eq!(receipt.get("executed"), Some(&json!(result.executed)));
    assert_eq!(receipt.get("text"), Some(&json!(result.text)));
}

async fn approve(
    host: &RuntimeToolHost,
    call: &ToolCall,
    before_decision: impl FnOnce(),
) -> ToolResult {
    let broker = host.approvals();
    let mut requests = broker.subscribe();
    let operator = async {
        let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.call_id, call.id);
        before_decision();
        assert!(broker
            .respond_bound(
                &request.approval_id,
                ApprovalDecision::Allow,
                request.context_digest.as_deref().unwrap(),
                request.context.as_ref().unwrap(),
            )
            .unwrap());
    };
    tokio::join!(host.execute(call), operator).0
}

fn assert_timeout(fixture: &Fixture, host: &RuntimeToolHost, result: &ToolResult, path: &str) {
    assert_eq!(result.status, ToolStatus::Denied);
    assert!(!result.executed);
    assert_eq!(result.text, TIMEOUT_TEXT);
    assert_eq!(result.meta["outcome"], "approval_timeout");
    let events = fixture.events();
    assert_receipt(
        &events,
        result,
        &[
            "approve_request",
            "approve_response",
            "action",
            "tool_result",
        ],
    );
    let response = events
        .iter()
        .find(|event| {
            event.kind() == Some("approve_response")
                && event.get("call_id").and_then(|id| id.as_str()) == Some(&result.call_id)
        })
        .unwrap();
    assert_eq!(response.get("decision"), Some(&json!("orphaned")));
    assert_eq!(
        response.get("refusal_reason"),
        Some(&json!("denied by timeout"))
    );
    assert!(host.approvals().pending().is_empty());
    assert_eq!(fixture.file(path), ORIGINAL);
}

#[tokio::test]
async fn unanswered_approval_times_out_without_an_effect() {
    let fixture = Fixture::new();
    let path = "file.txt";
    fixture.prepare(path);
    let host = fixture
        .host()
        .with_approval_timeout(Duration::from_millis(20));
    for tool in MUTATIONS {
        let result = host.execute(&mutation(tool, path)).await;
        assert_timeout(&fixture, &host, &result, path);
    }
}

#[tokio::test]
async fn responder_at_or_after_the_deadline_cannot_grant() {
    let fixture = Fixture::new();
    let path = "file.txt";
    fixture.prepare(path);
    let host = fixture
        .host()
        .with_approval_timeout(Duration::from_millis(30));
    let call = mutation("write", path);
    let broker = host.approvals();
    let mut requests = broker.subscribe();
    let operator = async {
        let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .unwrap()
            .unwrap();
        // Block this current-thread scheduler beyond the wall-clock deadline
        // so the response, not the waiter's timer, resolves the expired gate.
        let now = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(
            request.expires_at_ms.saturating_sub(now) + 2,
        ));
        assert!(broker
            .respond_bound(
                &request.approval_id,
                ApprovalDecision::Allow,
                request.context_digest.as_deref().unwrap(),
                request.context.as_ref().unwrap(),
            )
            .unwrap());
    };
    let (result, ()) = tokio::join!(host.execute(&call), operator);
    assert_timeout(&fixture, &host, &result, path);
}

#[tokio::test]
async fn stale_bound_approval_is_not_reported_as_a_timeout() {
    let fixture = Fixture::new();
    let path = "file.txt";
    fixture.prepare(path);
    let host = fixture.host();
    let call = mutation("edit", path);
    let broker = host.approvals();
    let mut requests = broker.subscribe();
    let operator = async {
        let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .unwrap()
            .unwrap();
        let mut context = request.context.unwrap();
        context.policy_version = "changed-policy".into();
        assert!(matches!(
            broker.respond_bound(
                &request.approval_id,
                ApprovalDecision::Allow,
                request.context_digest.as_deref().unwrap(),
                &context,
            ),
            Err(kepik_core::tools::ApprovalError::StaleContext)
        ));
    };
    let (result, ()) = tokio::join!(host.execute(&call), operator);
    assert_eq!(result.status, ToolStatus::Denied);
    assert!(!result.executed);
    assert_eq!(
        result.text,
        "no valid approval was recorded; no effect was executed"
    );
    assert_eq!(result.meta["outcome"], "approval_orphaned");
    assert_receipt(
        &fixture.events(),
        &result,
        &[
            "approve_request",
            "approve_response",
            "action",
            "tool_result",
        ],
    );
    assert_eq!(fixture.file(path), ORIGINAL);
}

#[tokio::test]
async fn writable_lease_allows_both_mutations_only_after_bound_approval() {
    let fixture = Fixture::new();
    let host = fixture
        .host()
        .with_territory_lease(lease(TerritoryAccessMode::ReadWrite));
    for tool in MUTATIONS {
        let path = format!("leased/{tool}.txt");
        fixture.prepare(&path);
        let result = approve(&host, &mutation(tool, &path), || {
            assert_eq!(fixture.file(&path), ORIGINAL);
        })
        .await;
        assert_eq!(result.status, ToolStatus::Succeeded, "{}", result.text);
        assert!(result.executed);
        assert_receipt(
            &fixture.events(),
            &result,
            &[
                "approve_request",
                "approve_response",
                "action",
                "effect_started",
                "tool_result",
            ],
        );
        assert_eq!(fixture.file(&path), CHANGED);
    }
}

async fn assert_refused_before_approval(
    fixture: &Fixture,
    host: &RuntimeToolHost,
    path: &str,
    reason: &str,
) {
    fixture.prepare(path);
    for tool in MUTATIONS {
        let result =
            tokio::time::timeout(Duration::from_secs(2), host.execute(&mutation(tool, path)))
                .await
                .expect("policy must refuse before awaiting approval");
        assert_eq!(result.status, ToolStatus::Rejected);
        assert_eq!(result.error_kind, Some(ToolErrorKind::Permission));
        assert!(!result.executed);
        assert!(result.text.contains(reason), "{}", result.text);
        assert_receipt(&fixture.events(), &result, &["action", "tool_result"]);
        assert_eq!(fixture.file(path), ORIGINAL);
    }
    assert!(host.approvals().pending().is_empty());
}

#[tokio::test]
async fn writable_lease_refuses_a_sibling_prefix_before_approval() {
    let fixture = Fixture::new();
    let host = fixture
        .host()
        .with_territory_lease(lease(TerritoryAccessMode::ReadWrite));
    assert_refused_before_approval(
        &fixture,
        &host,
        "leased-other/file.txt",
        "outside the territory lease boundary",
    )
    .await;
}

#[tokio::test]
async fn read_only_lease_refuses_mutations_before_approval() {
    let fixture = Fixture::new();
    let host = fixture
        .host()
        .with_territory_lease(lease(TerritoryAccessMode::ReadOnly));
    assert_refused_before_approval(
        &fixture,
        &host,
        "leased/file.txt",
        "territory lease is read-only",
    )
    .await;
}

#[tokio::test]
async fn time_expired_lease_refuses_mutations_before_approval() {
    let fixture = Fixture::new();
    let mut lease = lease(TerritoryAccessMode::ReadWrite);
    lease.expires_at = Some(10.0);
    let host = fixture
        .host()
        .with_territory_lease(lease)
        .with_territory_lease_clock(|| 10.0);
    assert_refused_before_approval(
        &fixture,
        &host,
        "leased/file.txt",
        "territory lease has expired",
    )
    .await;
}

#[tokio::test]
async fn sequence_expired_lease_refuses_mutations_before_approval() {
    let fixture = Fixture::new();
    let row = fixture
        .journal
        .lock()
        .unwrap()
        .emit("lease_checkpoint", json!({}))
        .unwrap();
    let mut lease = lease(TerritoryAccessMode::ReadWrite);
    lease.expires_seq = row.n();
    assert!(lease.expires_seq.is_some());
    let host = fixture.host().with_territory_lease(lease);
    assert_refused_before_approval(
        &fixture,
        &host,
        "leased/file.txt",
        "territory lease has expired",
    )
    .await;
}

#[tokio::test]
async fn lease_expiry_while_waiting_invalidates_an_approval_grant() {
    let fixture = Fixture::new();
    // The lease starts valid at this checkpoint. Request and response rows
    // advance the journal to the expiry boundary before the host can execute.
    let checkpoint = fixture
        .journal
        .lock()
        .unwrap()
        .emit("lease_checkpoint", json!({}))
        .unwrap();
    let mut lease = lease(TerritoryAccessMode::ReadWrite);
    lease.expires_seq = Some(checkpoint.n().unwrap() + 2);
    let host = fixture.host().with_territory_lease(lease);
    let path = "leased/file.txt";
    fixture.prepare(path);
    let result = approve(&host, &mutation("edit", path), || {
        assert_eq!(fixture.file(path), ORIGINAL);
    })
    .await;
    assert_eq!(result.status, ToolStatus::Rejected);
    assert_eq!(result.error_kind, Some(ToolErrorKind::Permission));
    assert!(!result.executed);
    assert!(result.text.contains("territory lease has expired"));
    assert_receipt(
        &fixture.events(),
        &result,
        &[
            "approve_request",
            "approve_response",
            "action",
            "tool_result",
        ],
    );
    assert_eq!(fixture.file(path), ORIGINAL);
}

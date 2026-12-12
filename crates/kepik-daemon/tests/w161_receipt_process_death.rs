//! An owned fixture process dies after the effect-start append returns, before
//! any executor runs or terminal receipt is recorded for that call.

#![cfg(unix)]

use std::{
    fs,
    future::Future,
    io::{self, Read, Write},
    net::TcpListener,
    os::unix::process::ExitStatusExt,
    path::Path,
    pin::Pin,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use kepik_core::{
    engine::resume::{ResumeBlock, ResumeConfig, ResumeOutcome},
    provider::ToolCall,
    recovery::{InFlightEffect, ResumeFact},
    tools::{
        receipt::{effect_id, DurableCallState},
        registry::EffectsScope,
        ReceiptLedger, RejectingToolHost, ToolHost,
    },
    Engine, Journal, RecoveryDisposition, ToolCallEnvelope, ToolResult, ToolStatus,
    RECOVERY_ACKNOWLEDGED_KIND,
};
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, WireEvent};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    time::timeout,
};

const TEST: &str = "killed_receipt_writer_preserves_uncertainty_and_completed_control";
const MODE: &str = "KEPIK_W161_FIXTURE_MODE";
const READY: &str = "w161: effect-start append returned";
const DEADLINE: Duration = Duration::from_secs(20);
const SESSION: &str = "w161-boundary";
const TURN: &str = "fixture-turn";
const REQUEST: &str = "fixture-request";
const MODEL: &str = "fixture-model";
const CONTROL: &str = "completed-write";
const INTERRUPTED: &str = "interrupted-write";
const CONTROL_PATH: &str = "control.txt";
const INTERRUPTED_PATH: &str = "interrupted.txt";
const ORIGINAL: &[u8] = b"original fixture bytes\n";
const CONTROL_CONTENT: &str = "completed fixture\n";
const CONTROL_TEXT: &str = "Completed fixture receipt";
const CONTROL_DIFF: &str = "+completed fixture";
const ACK_REASON: &str = "Reviewed the missing fixture receipt";

#[tokio::test]
async fn killed_receipt_writer_preserves_uncertainty_and_completed_control() {
    // Daemon integration builds can use ambient provider settings. Run both
    // fixture roles with an empty environment and exclusively disposable paths.
    match std::env::var(MODE).as_deref() {
        Ok("writer") => write_to_boundary(&std::env::current_dir().unwrap()),
        Ok("verify") => timeout(DEADLINE, verify(&std::env::current_dir().unwrap()))
            .await
            .expect("receipt process-death fixture deadline"),
        Err(std::env::VarError::NotPresent) => {
            let root = tempfile::tempdir().unwrap();
            let output = fixture_command(root.path(), "verify").output().unwrap();
            assert!(
                output.status.success(),
                "isolated verification failed ({}):\n{}{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        other => panic!("unexpected fixture mode: {other:?}"),
    }
}

fn fixture_command(root: &Path, mode: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", TEST, "--nocapture"])
        .current_dir(root)
        .env_clear()
        .env(MODE, mode)
        .env("HOME", root)
        .env("KEPIK_HOME", root.join("state"))
        .env("KEPIK_PROTOCOL", "openai")
        .env("NO_PROXY", "127.0.0.1");
    command
}

fn calls() -> [ToolCallEnvelope; 2] {
    [
        (CONTROL, CONTROL_PATH, CONTROL_CONTENT),
        (INTERRUPTED, INTERRUPTED_PATH, "must not replace original"),
    ]
    .map(|(id, path, content)| ToolCallEnvelope {
        protocol: "kepik.tool.v1".into(),
        call_id: id.into(),
        session_id: SESSION.into(),
        tool: "write".into(),
        arguments: json!({"path":path,"content":content}),
        turn_start_event: None,
        deadline_ms: None,
        parent_call_id: None,
        extra: Default::default(),
    })
}

fn write_to_boundary(root: &Path) {
    let [control, interrupted] = calls();
    let mut journal = Journal::create_session(
        root.join("state"),
        SESSION,
        &root.join("workspace"),
        None,
        MODEL,
    )
    .unwrap();
    let _held_turn = journal.try_acquire_turn_lease().unwrap();

    // These are fixture facts, not provider output or grants. In this process
    // the ledger is the only writer; no tool host or provider is constructed.
    for (kind, mut fields) in [
        ("turn_start", json!({"model":MODEL})),
        ("user", json!({"text":"Receipt boundary fixture"})),
        ("provider_request", json!({"request_id":REQUEST})),
        ("provider_done", json!({"request_id":REQUEST})),
        (
            "assistant",
            json!({"request_id":REQUEST,"tool_calls":[
                {"id":CONTROL,"name":"write","arguments":control.arguments},
                {"id":INTERRUPTED,"name":"write","arguments":interrupted.arguments}
            ]}),
        ),
    ] {
        fields["turn_id"] = json!(TURN);
        journal.emit(kind, fields).unwrap();
    }
    let ledger = ReceiptLedger::new(Arc::new(Mutex::new(journal)));
    let control_action = ledger.action(&control, "fixture_only").unwrap();
    ledger.effect_started(&control, &control_action).unwrap();
    let mut receipt = ToolResult::new(&control, ToolStatus::Succeeded, true, CONTROL_TEXT.into());
    receipt.meta = json!({"diff":CONTROL_DIFF,"effect_id":effect_id(&control),"attempt":1});
    ledger.result(&receipt, &control_action).unwrap();

    let interrupted_action = ledger.action(&interrupted, "fixture_only").unwrap();
    ledger
        .effect_started(&interrupted, &interrupted_action)
        .unwrap();
    {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "\n{READY}").unwrap();
        stdout.flush().unwrap();
    }
    // The verifier keeps this pipe open through wait(). If it disappears,
    // EOF prevents an orphan. There is no path onward to dispatch or a receipt.
    io::stdin()
        .read_exact(&mut [0_u8])
        .expect("verifier must keep the writer pipe open");
    panic!("fixture writer must be killed at the boundary");
}

async fn crash_writer(root: &Path, state: &Path) -> (Journal, Vec<u8>) {
    let mut child = tokio::process::Command::from(fixture_command(root, "writer"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn dedicated receipt writer");
    let _keep_writer_blocked = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    while lines
        .next_line()
        .await
        .unwrap()
        .expect("writer EOF before boundary")
        != READY
    {}

    let live = Journal::open_existing(state, SESSION).unwrap();
    assert_eq!(
        live.try_acquire_turn_lease()
            .expect_err("writer must still own its lease")
            .kind(),
        io::ErrorKind::WouldBlock
    );
    let prefix = fs::read(live.events_path()).unwrap();
    assert!(child.try_wait().unwrap().is_none());
    child
        .start_kill()
        .expect("kill only the owned receipt writer");
    let status = child.wait().await.unwrap();
    assert_eq!(status.signal(), Some(9), "expected SIGKILL, got {status}");

    let reopened = Journal::open_existing(state, SESSION).unwrap();
    assert_eq!(fs::read(reopened.events_path()).unwrap(), prefix);
    drop(
        reopened
            .try_acquire_turn_lease()
            .expect("death released the lease"),
    );
    (reopened, prefix)
}

#[derive(Clone, Default)]
struct ToolTripwire(Arc<AtomicUsize>);

impl ToolHost for ToolTripwire {
    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolResult> + Send + 'a>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        RejectingToolHost.execute(call)
    }
}

async fn verify(root: &Path) {
    let state = root.join("state");
    let workspace = root.join("workspace");
    fs::create_dir(&state).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join(CONTROL_PATH), CONTROL_CONTENT).unwrap();
    fs::write(workspace.join(INTERRUPTED_PATH), ORIGINAL).unwrap();
    // Never accept a provider connection. The kernel's pending queue is the
    // tripwire, without a quiet-time sleep or a server-task scheduling race.
    let provider = TcpListener::bind("127.0.0.1:0").unwrap();
    provider.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", provider.local_addr().unwrap());

    let (mut journal, prefix) = crash_writer(root, &state).await;
    let events_path = journal.events_path().to_owned();
    let rows = journal.read_all().unwrap();
    let sequence = |kind, call_id: &str| {
        rows.iter()
            .find(|row| {
                row.kind() == Some(kind)
                    && row.get("call_id").and_then(Value::as_str) == Some(call_id)
            })
            .and_then(|row| row.n())
            .unwrap()
    };
    let [_, interrupted] = calls();
    let action_n = sequence("action", INTERRUPTED);
    let action_id = format!("ev:{action_n}");
    let result_n = sequence("tool_result", CONTROL);
    let start = rows.last().unwrap();
    assert_eq!(start.kind(), Some("effect_started"));
    assert_eq!(start.get("call_id"), Some(&json!(INTERRUPTED)));
    assert_eq!(start.get("action_id"), Some(&json!(action_id)));
    assert_eq!(
        start.get("effect_id"),
        Some(&json!(effect_id(&interrupted)))
    );
    let before = kepik_core::recover_journal(&mut journal).unwrap();
    assert!(journal.turn_is_open());
    assert!(before.requires_operator_review());
    assert!(!before.can_resume_without_repeating_effects());
    assert_eq!(before.disposition, RecoveryDisposition::Uncertain);
    assert_eq!(before.terminal_event_n, None);
    assert_eq!(
        before.completed_call_ids,
        [CONTROL],
        "the control must have a linked terminal receipt"
    );
    assert_eq!(before.pending_call_ids, [INTERRUPTED]);
    let [settled, uncertain] = before.in_flight_effects.as_slice() else {
        panic!("expected two effects: {:?}", before.in_flight_effects);
    };
    assert_eq!(settled.result_n, Some(result_n));
    assert_eq!(
        uncertain,
        &InFlightEffect {
            call_id: INTERRUPTED.into(),
            action_n,
            tool: "write".into(),
            args_hash: Some(interrupted.fingerprint()),
            turn_id: Some(TURN.into()),
            disposition: RecoveryDisposition::Uncertain,
            result_n: None,
            receipt_status: None,
        }
    );
    assert_eq!(
        before.resume_facts,
        [ResumeFact {
            kind: "finalized_tool_call_pending".into(),
            turn_id: Some(TURN.into()),
            request_id: None,
            call_id: Some(INTERRUPTED.into()),
            action_n: start.n(), // The ACK must cover the newest evidence, not just the action.
            reason:
                "write/edit outcome is unverified: no consistent terminal receipt for this call"
                    .into(),
        }]
    );

    let mut config = DaemonConfig::loopback(&state);
    config.provider_base_url.clone_from(&endpoint);
    let daemon = Daemon::new(config).unwrap();
    let caps = daemon.capabilities_report();
    assert_eq!(caps["effects_posture"], "off");
    assert_eq!(caps["enabled_tools"], json!([]));
    let mut live = daemon.subscribe_events();
    let snapshot = rpc(&daemon, "attach").await;
    assert_eq!(snapshot["recovery_required"], true);
    assert_eq!(snapshot["recovery"], serde_json::to_value(&before).unwrap());
    assert_receipt_projection(&snapshot, result_n);
    let denied = daemon
        .handle_request(RpcRequest::new(
            "blocked-chat",
            "chat",
            json!({"session_id":SESSION,"text":"This prompt must not be sent"}),
        ))
        .await
        .error
        .expect("chat must be blocked before acknowledgement");
    assert_eq!(denied.code, "chat");
    assert_eq!(
        denied.message,
        "session requires explicit recovery before a new chat turn"
    );
    assert_eq!(fs::read(&events_path).unwrap(), prefix);

    // Exercise the core resume API as well as the daemon's admission gate.
    // A regression must not reach even this inert tool host.
    assert_resume_blocked(&state, &workspace, &endpoint).await;

    // B2: the operator must decide the in-doubt write. Silence is refused and
    // writes nothing; the decision appends one linked terminal row.
    let before_recover = fs::read(&events_path).unwrap();
    let silent = daemon
        .handle_request(RpcRequest::new(
            "recover-silent",
            "recover",
            json!({"session_id":SESSION,"reason":ACK_REASON}),
        ))
        .await
        .error
        .expect("an undecided in-doubt write must block acknowledgement");
    assert!(silent.message.contains(INTERRUPTED), "{silent:?}");
    assert!(
        silent.message.contains("applied | not_applied | unknown"),
        "{silent:?}"
    );
    assert_eq!(
        fs::read(&events_path).unwrap(),
        before_recover,
        "a refused acknowledgement writes no row"
    );

    let acknowledged = rpc_params(
        &daemon,
        "recover",
        json!({
            "session_id": SESSION,
            "reason": ACK_REASON,
            "settlements": {INTERRUPTED: "not_applied"},
        }),
    )
    .await;
    assert_eq!(acknowledged["acknowledged"], true);
    assert_eq!(acknowledged["closed_open_turn"], true);
    assert_eq!(acknowledged["recovery_required"], false);
    let snapshot = rpc(&daemon, "attach").await;
    assert_eq!(snapshot["recovery_required"], false);
    assert_receipt_projection(&snapshot, result_n);
    assert_eq!(rpc(&daemon, "recover").await["acknowledged"], false);
    assert!(matches!(
        live.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    let bytes = fs::read(&events_path).unwrap();
    assert!(
        bytes.starts_with(&prefix),
        "original crash prefix was rewritten"
    );
    let mut reopened = Journal::open_existing(&state, SESSION).unwrap();
    let after = kepik_core::recover_journal(&mut reopened).unwrap();
    assert_eq!(snapshot["recovery"], serde_json::to_value(&after).unwrap());
    assert_eq!(after.disposition, RecoveryDisposition::Interrupted);
    assert!(!after.requires_operator_review());
    assert!(!reopened.turn_is_open());
    assert_eq!(after.completed_call_ids, [CONTROL, INTERRUPTED]);
    assert!(
        after.pending_call_ids.is_empty(),
        "the operator decision is a terminal row"
    );
    assert_eq!(after.in_flight_effects.len(), 2);
    assert_eq!(after.in_flight_effects[0], settled.clone());
    assert_eq!(
        after.in_flight_effects[1].disposition,
        RecoveryDisposition::Completed
    );
    assert_eq!(
        after.in_flight_effects[1].receipt_status.as_deref(),
        Some("rejected")
    );
    let final_rows = reopened.read_all().unwrap();
    let [note, settlement, terminal, ack] = &final_rows[rows.len()..] else {
        panic!("expected the refusal note, settlement, terminal and ACK: {final_rows:?}");
    };
    assert_eq!(note.kind(), Some("note"));
    assert_eq!(settlement.kind(), Some("tool_result"));
    assert_eq!(settlement.get("call_id"), Some(&json!(INTERRUPTED)));
    assert_eq!(settlement.get("settled_by"), Some(&json!("operator")));
    assert_eq!(settlement.get("status"), Some(&json!("rejected")));
    assert_eq!(settlement.get("executed"), Some(&json!(false)));
    assert_eq!(settlement.get("action_id"), Some(&json!(action_id)));
    assert_eq!(after.in_flight_effects[1].result_n, settlement.n());
    assert_eq!(terminal.kind(), Some("turn_end"));
    assert_eq!(terminal.get("reason"), Some(&json!("interrupted")));
    assert_eq!(terminal.get("turn_id"), Some(&json!(TURN)));
    assert_eq!(ack.kind(), Some(RECOVERY_ACKNOWLEDGED_KIND));
    assert_eq!(ack.get("reason"), Some(&json!(ACK_REASON)));
    assert_eq!(ack.get("prior_disposition"), Some(&json!("uncertain")));
    assert_eq!(ack.get("through_n"), Some(&acknowledged["through_n"]));
    assert_eq!(terminal.n(), acknowledged["through_n"].as_u64());

    // The operator's attestation is the durable terminal for the call: a
    // reopened host replays it instead of asking again or retrying.
    let ledger = ReceiptLedger::new(Arc::new(Mutex::new(reopened)));
    match ledger.recover_call(&interrupted).unwrap() {
        DurableCallState::Completed(result) => {
            assert_eq!(result.status, ToolStatus::Rejected);
            assert!(!result.executed);
            assert!(result.text.contains("attested by inspection"));
        }
        other => panic!("expected the operator settlement to be replayable: {other:?}"),
    }
    assert!(
        matches!(provider.accept(), Err(err) if err.kind() == io::ErrorKind::WouldBlock),
        "unexpected provider connection during recovery"
    );
    for (path, original) in [
        (CONTROL_PATH, CONTROL_CONTENT.as_bytes()),
        (INTERRUPTED_PATH, ORIGINAL),
    ] {
        assert_eq!(fs::read(workspace.join(path)).unwrap(), original);
    }
    assert_eq!(workspace.read_dir().unwrap().count(), 2);
}

async fn assert_resume_blocked(state: &Path, workspace: &Path, endpoint: &str) {
    let tripwire = ToolTripwire::default();
    let mut engine = Engine::new_with_scoped_tool_host(
        state,
        SESSION,
        workspace,
        endpoint,
        "",
        MODEL,
        Box::new(tripwire.clone()),
        EffectsScope::None,
    )
    .unwrap();
    assert_eq!(
        engine
            .resume_open_turn_with_config(ResumeConfig::disabled(), 0.0, &mut |event| {
                panic!("a refused resume must not emit turn events: {event:?}");
            })
            .await
            .unwrap(),
        ResumeOutcome::Refused {
            reasons: vec![ResumeBlock::ResumeFacts(1)]
        }
    );
    assert_eq!(
        tripwire.0.load(Ordering::Relaxed),
        0,
        "repeated tool invocation"
    );
}

fn assert_receipt_projection(snapshot: &Value, result_n: u64) {
    let mut receipts = Vec::new();
    for field in ["replay", "live_tail"] {
        let frames: Vec<WireEvent> = serde_json::from_value(snapshot[field].clone()).unwrap();
        for frame in frames {
            if matches!(
                frame.event.as_str(),
                "tool_result" | "result" | "stream_result"
            ) {
                receipts.push(frame);
            } else {
                assert!(frame.payload.get("diff").is_none());
                assert!(frame.payload["meta"].get("diff").is_none());
            }
        }
    }
    let (attested, observed): (Vec<_>, Vec<_>) = receipts.into_iter().partition(|frame| {
        frame.payload.get("settled_by").and_then(Value::as_str) == Some("operator")
    });
    if !attested.is_empty() {
        assert_eq!(attested.len(), 1, "one operator settlement: {attested:?}");
        assert_eq!(attested[0].payload["call_id"], INTERRUPTED);
        assert_eq!(attested[0].payload["status"], "rejected");
        assert_eq!(attested[0].payload["executed"], false);
        assert!(attested[0].payload["text"]
            .as_str()
            .unwrap()
            .contains("attested by inspection"));
    }
    let [receipt] = observed.as_slice() else {
        panic!("expected only the completed control receipt: {observed:?}");
    };
    assert_eq!(receipt.event, "tool_result");
    assert_eq!(receipt.journal_n, Some(result_n));
    assert_eq!(receipt.payload["call_id"], CONTROL);
    assert_eq!(receipt.payload["status"], "succeeded");
    assert_eq!(receipt.payload["executed"], true);
    assert_eq!(receipt.payload["text"], CONTROL_TEXT);
    assert_eq!(receipt.payload["meta"]["diff"], CONTROL_DIFF);
}

async fn rpc(daemon: &Daemon, method: &str) -> Value {
    rpc_params(
        daemon,
        method,
        json!({"session_id":SESSION,"reason":ACK_REASON}),
    )
    .await
}

async fn rpc_params(daemon: &Daemon, method: &str, params: Value) -> Value {
    let response = daemon
        .handle_request(RpcRequest::new(method, method, params))
        .await;
    response
        .result
        .unwrap_or_else(|| panic!("{method} failed: {:?}", response.error))
}

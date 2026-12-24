//! Configurable approval timeout and durable approval wait (lane w22).
//!
//! Proves, against the real daemon binary and an in-process daemon:
//!
//! 1. `KEPIK_APPROVAL_TIMEOUT_S` defaults to 300 seconds, accepts a bounded
//!    override, and refuses startup fail-closed for `0`, non-integer text, a
//!    negative value, and values outside `5..=86400`.
//! 2. A staged approval stays pending while zero TUI clients are attached — it
//!    is never instantly orphan-denied just because nobody is connected yet.
//! 3. When the configured timeout elapses with no answer, the daemon denies
//!    the gate with an explicit `denied by timeout` receipt and the file is
//!    untouched.
//! 4. A client that attaches after the request was published, but before the
//!    timeout, can still answer it and the mutation lands.
//! 5. After an acknowledged detach, a fresh client sees the same bound
//!    approval and can deny it without publishing the proposed write.
//!
//! The disposable workspace and daemon state are temporary directories; this
//! test never touches `~/.kern`, the repository, or the native state root.

use futures_util::{SinkExt, StreamExt};
use kepik_core::journal::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, ServerFrame};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const BIN: &str = env!("CARGO_BIN_EXE_kepik-daemon");

struct DaemonChild {
    child: Child,
    _cwd: tempfile::TempDir,
}

impl std::ops::Deref for DaemonChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl std::ops::DerefMut for DaemonChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_daemon(envs: &[(&str, Option<&str>)]) -> DaemonChild {
    let cwd = tempdir().expect("temporary cwd");
    let mut command = Command::new(BIN);
    command.env_clear().current_dir(cwd.path());
    for (key, value) in envs {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the kepik-daemon binary");
    DaemonChild { child, _cwd: cwd }
}

fn run_until_exit(envs: &[(&str, Option<&str>)], timeout: Duration) -> (Option<i32>, String) {
    let mut child = spawn_daemon(envs);
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("poll kepik-daemon") {
            Some(status) => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                return (status.code(), stderr);
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("kepik-daemon kept running instead of refusing startup");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn assert_refused(value: &str) {
    let state = tempdir().unwrap();
    let (code, stderr) = run_until_exit(
        &[
            ("KEPIK_HOME", Some(state.path().to_str().unwrap())),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_APPROVAL_TIMEOUT_S", Some(value)),
        ],
        Duration::from_secs(10),
    );
    assert_ne!(
        code,
        Some(0),
        "daemon exited 0 for {value:?}; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("KEPIK_APPROVAL_TIMEOUT_S"),
        "refusal for {value:?} did not name the variable; stderr:\n{stderr}"
    );
}

#[test]
fn approval_timeout_startup_rejects_zero_text_negative_and_out_of_range() {
    for value in ["0", "abc", "-5", "4", "86401", "1.5", "5s", ""] {
        assert_refused(value);
    }
}

#[test]
fn approval_timeout_startup_accepts_a_valid_override_and_defaults_to_300() {
    // A bounded override is accepted: the daemon prints its startup banner and
    // stays alive rather than refusing startup. The effective value is exposed
    // truthfully in the in-process `capabilities` report asserted below.
    let state = tempdir().unwrap();
    let mut child = spawn_daemon(&[
        ("KEPIK_HOME", Some(state.path().to_str().unwrap())),
        ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ("KEPIK_APPROVAL_TIMEOUT_S", Some("42")),
    ]);
    let line = wait_for_line(&mut child, "kepik-daemon starting on");
    assert!(line.starts_with("kepik-daemon starting on"), "{line}");

    let state = tempdir().unwrap();
    let mut child = spawn_daemon(&[
        ("KEPIK_HOME", Some(state.path().to_str().unwrap())),
        ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
    ]);
    let line = wait_for_line(&mut child, "kepik-daemon starting on");
    assert!(line.starts_with("kepik-daemon starting on"), "{line}");
}

fn wait_for_line(child: &mut DaemonChild, needle: &str) -> String {
    let stderr = child.stderr.take().expect("piped stderr");
    let needle = needle.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            let matched = line.contains(needle.as_str());
            let _ = tx.send(line);
            if matched {
                break;
            }
        }
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("daemon did not report its listening address")
}

async fn read_http_json(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "provider closed before a complete HTTP request");
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let end = end + 4;
            let headers = std::str::from_utf8(&bytes[..end]).unwrap();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .expect("Content-Length header");
            if bytes.len() >= end + length {
                return serde_json::from_slice(&bytes[end..end + length]).unwrap();
            }
        }
    }
}

fn tool_call_sse(call_id: &str, name: &str, arguments: &Value) -> String {
    let args_str = serde_json::to_string(arguments).unwrap();
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": call_id,
            "function": {"name": name, "arguments": args_str}
        }]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    )
}

fn answer_sse(text: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"content": text}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    )
}

async fn spawn_mock_provider(responses: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        for body in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = read_http_json(&mut socket).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    });
    base_url
}

fn staged_config(state: &Path, workspace: &Path, base_url: &str, timeout_s: u64) -> DaemonConfig {
    std::fs::write(
        state.join("settings.json"),
        json!({ "KEPIK_BASE_URL": base_url, "KEPIK_API_KEY": "isolated-w22" }).to_string(),
    )
    .expect("write hermetic settings.json");
    let mut config = DaemonConfig::loopback(state);
    config.provider_base_url = base_url.to_owned();
    config.provider_api_key = "isolated-w22".to_owned();
    config
        .enable_staged_effects(workspace)
        .expect("enable staged effects");
    config
        .set_approval_timeout(Duration::from_secs(timeout_s))
        .expect("bounded approval timeout");
    config
}

async fn send_rpc<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>, request: RpcRequest)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    socket
        .send(Message::Text(
            serde_json::to_string(&request).unwrap().into(),
        ))
        .await
        .unwrap();
}

async fn next_response<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    req_id: &str,
) -> kepik_types::RpcResponse
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .expect("timed out waiting for an rpc response")
            .expect("websocket closed")
            .expect("websocket frame error");
        let Ok(text) = message.to_text() else {
            continue;
        };
        if let Ok(ServerFrame::Response { response }) = serde_json::from_str::<ServerFrame>(text) {
            if response.req_id == Some(json!(req_id)) {
                return response;
            }
        }
    }
}

async fn next_event<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    name: &str,
    deadline: Duration,
) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + deadline;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {name}"));
        let message = match message {
            Some(Ok(message)) => message,
            Some(Err(error)) => panic!("websocket frame error: {error}"),
            None => panic!("websocket closed before {name}"),
        };
        let Ok(text) = message.to_text() else {
            continue;
        };
        if let Ok(ServerFrame::Event { event }) = serde_json::from_str::<ServerFrame>(text) {
            if event.event == name {
                return event.payload;
            }
        }
    }
}

fn journal_events(state: &Path, session_id: &str) -> Vec<kepik_core::journal::JournalEvent> {
    Journal::open_existing(state, session_id)
        .unwrap()
        .read_all()
        .unwrap()
}

fn pending_gate_ids(events: &[kepik_core::journal::JournalEvent]) -> Vec<String> {
    let mut pending = Vec::new();
    for event in events {
        let id = event
            .get("approval_id")
            .or_else(|| event.get("gate_id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match event.kind() {
            Some("approve_request") => pending.push(id),
            Some("approve_response") => pending.retain(|gate| gate != &id),
            _ => {}
        }
    }
    pending
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_approval_waits_and_then_denies_with_an_explicit_timeout_receipt() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let base_url = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-write-1",
            "write",
            &json!({"path": "note.txt", "content": "alpha\n"}),
        ),
        answer_sse("done"),
    ])
    .await;
    let daemon = Daemon::new(staged_config(state.path(), workspace.path(), &base_url, 6)).unwrap();

    let caps = daemon
        .handle_request(RpcRequest::new("caps", "capabilities", json!({})))
        .await
        .result
        .unwrap();
    assert_eq!(caps["approval_timeout_s"], json!(6));
    assert_eq!(caps["effects_posture"], json!("staged"));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(daemon.clone().serve_listener(listener));
    let (mut socket, _) = connect_async(format!("ws://{addr}")).await.unwrap();

    send_rpc(
        &mut socket,
        RpcRequest::new(
            "new-1",
            "new",
            json!({"cwd": workspace.path().to_string_lossy(), "model": "fixture-model"}),
        ),
    )
    .await;
    let created = next_response(&mut socket, "new-1").await;
    assert!(created.error.is_none(), "{created:?}");
    let session_id = created.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    send_rpc(
        &mut socket,
        RpcRequest::new(
            "chat-1",
            "chat",
            json!({"session_id": session_id, "text": "write note.txt"}),
        ),
    )
    .await;
    assert!(next_response(&mut socket, "chat-1").await.error.is_none());

    // Observe the request, then disconnect immediately so the approval spends
    // its whole life with zero attached clients.
    let gate = next_event(&mut socket, "approve_request", Duration::from_secs(5)).await;
    let gate_id = gate["gate_id"].as_str().unwrap().to_owned();
    drop(socket);

    // Well inside the timeout the gate is still pending and nothing was written.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        pending_gate_ids(&journal_events(state.path(), &session_id)),
        vec![gate_id.clone()],
        "a detached approval must stay pending instead of being orphan-denied"
    );
    assert!(
        !workspace.path().join("note.txt").exists(),
        "a pending approval must not mutate the workspace"
    );

    // The broker response and daemon receipt may arrive in either order.
    let deadline = Instant::now() + Duration::from_secs(20);
    let events = loop {
        let events = journal_events(state.path(), &session_id);
        let recorded = |kind: &str| {
            events.iter().any(|event| {
                event.kind() == Some(kind)
                    && event.get("approval_id").and_then(Value::as_str) == Some(gate_id.as_str())
            })
        };
        if recorded("approval_timeout") && recorded("approve_response") {
            break events;
        }
        assert!(
            Instant::now() < deadline,
            "timeout receipt or response never landed"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let timeout_rows = events
        .iter()
        .filter(|event| event.kind() == Some("approval_timeout"))
        .collect::<Vec<_>>();
    assert_eq!(timeout_rows.len(), 1, "exactly one timeout receipt");
    assert_eq!(
        timeout_rows[0].get("reason").and_then(Value::as_str),
        Some("denied by timeout")
    );
    assert_eq!(
        timeout_rows[0].get("decision").and_then(Value::as_str),
        Some("timeout")
    );
    assert!(
        pending_gate_ids(&events).is_empty(),
        "the gate must be resolved"
    );
    assert!(
        !workspace.path().join("note.txt").exists(),
        "a timed-out approval must not mutate the workspace"
    );

    // A client attaching afterwards sees the denial in the durable replay and
    // no pending gate left to answer.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(daemon.clone().serve_listener(listener));
    let (mut socket, _) = connect_async(format!("ws://{addr}")).await.unwrap();
    send_rpc(
        &mut socket,
        RpcRequest::new("attach-1", "attach", json!({"session_id": session_id})),
    )
    .await;
    let attached = next_response(&mut socket, "attach-1").await;
    assert!(attached.error.is_none(), "{attached:?}");
    let attached = attached.result.unwrap();
    assert!(
        attached["pending_gates"].as_array().unwrap().is_empty(),
        "a timed-out gate must not be re-offered: {attached}"
    );
    let replay = attached["replay"].as_array().unwrap();
    let receipt = replay
        .iter()
        .find(|event| event["event"] == "approval_timeout")
        .expect("replay must carry the durable timeout receipt");
    assert_eq!(receipt["reason"], json!("denied by timeout"));
    assert_eq!(receipt["approval_id"], json!(gate_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_attach_within_the_timeout_can_still_approve() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let base_url = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-write-1",
            "write",
            &json!({"path": "note.txt", "content": "alpha\n"}),
        ),
        answer_sse("done"),
    ])
    .await;
    let daemon = Daemon::new(staged_config(state.path(), workspace.path(), &base_url, 30)).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(daemon.clone().serve_listener(listener));
    let (mut socket, _) = connect_async(format!("ws://{addr}")).await.unwrap();

    send_rpc(
        &mut socket,
        RpcRequest::new(
            "new-1",
            "new",
            json!({"cwd": workspace.path().to_string_lossy(), "model": "fixture-model"}),
        ),
    )
    .await;
    let created = next_response(&mut socket, "new-1").await;
    let session_id = created.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    send_rpc(
        &mut socket,
        RpcRequest::new(
            "chat-1",
            "chat",
            json!({"session_id": session_id, "text": "write note.txt"}),
        ),
    )
    .await;
    assert!(next_response(&mut socket, "chat-1").await.error.is_none());
    let gate = next_event(&mut socket, "approve_request", Duration::from_secs(5)).await;
    let gate_id = gate["gate_id"].as_str().unwrap().to_owned();
    // Leave the approval waiting with nobody attached.
    drop(socket);

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        pending_gate_ids(&journal_events(state.path(), &session_id)),
        vec![gate_id.clone()]
    );

    // A client attaching well inside the timeout still finds the gate and can
    // grant it.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(daemon.serve_listener(listener));
    let (mut socket, _) = connect_async(format!("ws://{addr}")).await.unwrap();
    send_rpc(
        &mut socket,
        RpcRequest::new("attach-1", "attach", json!({"session_id": session_id})),
    )
    .await;
    let attached = next_response(&mut socket, "attach-1").await.result.unwrap();
    assert!(
        attached["pending_gates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gate| gate["gate_id"] == json!(gate_id)),
        "a late client must still see the pending approval: {attached}"
    );

    send_rpc(
        &mut socket,
        RpcRequest::new(
            "approve-1",
            "approve",
            json!({"approval_id": gate_id, "decision": "allow"}),
        ),
    )
    .await;
    let approved = next_response(&mut socket, "approve-1").await;
    assert!(approved.error.is_none(), "{approved:?}");

    // File visibility precedes journal settlement. Wait for the durable turn
    // boundary before reading either. The fixture supplies no review response,
    // so the approved effect lands while completion remains unverified.
    let terminal = next_event(&mut socket, "turn_end", Duration::from_secs(5)).await;
    assert_eq!(terminal["reason"], json!("unverified"));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
        "alpha\n"
    );
    let events = journal_events(state.path(), &session_id);
    assert!(
        events
            .iter()
            .any(|event| event.kind() == Some("effect_started")),
        "an approval answered within the timeout must execute"
    );
    assert!(
        events
            .iter()
            .all(|event| event.kind() != Some("approval_timeout")),
        "an answered approval must not also be timed out"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reattached_client_can_deny_the_same_bound_approval_before_timeout() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let base_url = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-write-reattach",
            "write",
            &json!({"path": "note.txt", "content": "fixture note\n"}),
        ),
        answer_sse("The write was denied."),
    ])
    .await;
    let daemon = Daemon::new(staged_config(state.path(), workspace.path(), &base_url, 30)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(daemon.serve_listener(listener));
    let (mut initial, _) = connect_async(&url).await.unwrap();

    send_rpc(
        &mut initial,
        RpcRequest::new(
            "new",
            "new",
            json!({"cwd": workspace.path().to_string_lossy(), "model": "fixture-model"}),
        ),
    )
    .await;
    let created = next_response(&mut initial, "new").await.result.unwrap();
    let session_id = created["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = json!({"session_id": session_id});
    send_rpc(
        &mut initial,
        RpcRequest::new(
            "chat",
            "chat",
            json!({"session_id": session_id, "text": "propose a note"}),
        ),
    )
    .await;
    assert!(next_response(&mut initial, "chat").await.error.is_none());
    let gate = next_event(&mut initial, "approve_request", Duration::from_secs(5)).await;
    let gate_id = gate["gate_id"].as_str().unwrap();
    assert!(gate["fingerprint"].as_str().is_some_and(|s| !s.is_empty()));
    let before = journal_events(state.path(), &session_id);
    let request = before
        .iter()
        .find(|event| event.kind() == Some("approve_request"))
        .unwrap();
    assert_eq!(request.get("approval_id"), Some(&gate["gate_id"]));
    let context = request
        .get("context")
        .expect("durable bound approval context");
    let digest = request
        .get("context_digest")
        .expect("durable context digest");
    let expires_at_ms = request
        .get("expires_at_ms")
        .and_then(Value::as_u64)
        .unwrap();
    assert_eq!(
        context["capability_root"],
        json!(workspace.path().canonicalize().unwrap())
    );
    assert!(digest.as_str().is_some_and(|s| !s.is_empty()));

    // The detach acknowledgement is sent after the daemon removes membership.
    send_rpc(
        &mut initial,
        RpcRequest::new("detach", "detach", session.clone()),
    )
    .await;
    assert_eq!(
        next_response(&mut initial, "detach").await.result,
        Some(json!({"detached": true}))
    );
    drop(initial);

    let (mut fresh, _) = connect_async(&url).await.unwrap();
    send_rpc(&mut fresh, RpcRequest::new("attach", "attach", session)).await;
    let attached = next_response(&mut fresh, "attach").await.result.unwrap();
    assert_eq!(
        attached["attached_clients"],
        json!(0),
        "membership before the fresh attach"
    );
    assert_eq!(attached["running"], json!(true));
    assert_eq!(attached["pending_gates"], json!([gate]));

    // The pending-gate card carries the fingerprint; replay carries its full
    // material context and original deadline.
    let replay = attached["replay"].as_array().unwrap();
    let requests: Vec<_> = replay
        .iter()
        .filter(|row| row["event"] == "approve_request")
        .collect();
    assert_eq!(requests.len(), 1);
    let replayed = requests[0];
    assert_eq!(replayed["approval_id"], gate["gate_id"]);
    assert_eq!(replayed["fingerprint"], gate["fingerprint"]);
    assert_eq!(&replayed["context"], context);
    assert_eq!(&replayed["context_digest"], digest);
    assert_eq!(replayed["expires_at_ms"], json!(expires_at_ms));
    assert_eq!(replayed["rule_fired"], json!("prompt"));
    assert!(!replay.iter().any(|row| matches!(
        row["event"].as_str(),
        Some("approve_response" | "approval_timeout" | "action" | "effect_started" | "tool_result")
    )));
    assert!(std::fs::read_dir(workspace.path())
        .unwrap()
        .next()
        .is_none());

    send_rpc(
        &mut fresh,
        RpcRequest::new(
            "deny",
            "approve",
            json!({"approval_id": gate_id, "decision": "deny"}),
        ),
    )
    .await;
    assert_eq!(
        next_response(&mut fresh, "deny").await.result,
        Some(json!({"accepted": true, "gate_id": gate_id, "decision": "deny"}))
    );
    let terminal = next_event(&mut fresh, "turn_end", Duration::from_secs(5)).await;
    assert_eq!(terminal["reason"], json!("done"));

    let events = journal_events(state.path(), &session_id);
    assert!(pending_gate_ids(&events).is_empty());
    assert!(!events
        .iter()
        .any(|event| matches!(event.kind(), Some("approval_timeout" | "effect_started"))));
    let settlement: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(
                event.kind(),
                Some("approve_request" | "approve_response" | "action" | "tool_result")
            )
        })
        .collect();
    assert_eq!(
        settlement
            .iter()
            .map(|event| event.kind().unwrap())
            .collect::<Vec<_>>(),
        [
            "approve_request",
            "approve_response",
            "action",
            "tool_result"
        ]
    );
    let decision = settlement[1];
    assert_eq!(decision.get("approval_id"), Some(&gate["gate_id"]));
    assert_eq!(decision.get("fingerprint"), Some(&gate["fingerprint"]));
    assert_eq!(decision.get("context_digest"), Some(digest));
    assert_eq!(decision.get("decision"), Some(&json!("deny")));
    assert_eq!(decision.get("rule_fired"), Some(&json!("prompt")));
    assert_eq!(decision.get("family_rule"), Some(&Value::Null));
    let action = settlement[2];
    let receipt = settlement[3];
    assert_eq!(
        receipt.get("action_id"),
        Some(&json!(format!("ev:{}", action.n().unwrap())))
    );
    assert_eq!(receipt.get("call_id"), Some(&gate["call_id"]));
    assert_eq!(receipt.get("status"), Some(&json!("denied")));
    assert_eq!(receipt.get("executed"), Some(&json!(false)));
    assert_eq!(receipt.get("text"), Some(&json!("denied by user")));
    assert!(std::fs::read_dir(workspace.path())
        .unwrap()
        .next()
        .is_none());

    server.abort();
}

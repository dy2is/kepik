//! End-to-end integration tests for the user-authorized staged write/edit slice.
//!
//! Uses a hermetic mock OpenAI SSE provider over loopback TCP and disposable
//! `tempdir` workspaces (never `~/.kern` or the repository).
//!
//! Proves:
//! 1. A staged daemon session advertises `{read, write, edit}` ONLY (never
//!    `exec`, `proc`, `fetch`, etc.), while default posture stays `off`.
//! 2. `write` and `edit` inside the disposable workspace wait for an explicit
//!    `approve` RPC (`allow`) before mutating the file, and record truthful
//!    journal receipts (`action` -> `effect_started` -> `tool_result`).
//! 3. Denying a `write` or `edit` via `approve` (`deny`) leaves the file
//!    untouched and records `action` + `tool_result` (`denied`, `executed: false`)
//!    with zero `effect_started` rows.
//! 4. An `exec` tool call from the provider is refused BEFORE policy with
//!    `action` + `tool_result` (`not_executed`, `executed: false`) and ZERO
//!    `effect_started` rows.
//! 5. A session whose workspace is outside the staged effects root is refused
//!    before any provider call.
//! 6. Refusing a family allow leaves the bound request usable, and approval
//!    for one mutation does not authorize the next.

use futures_util::{SinkExt, StreamExt};
use kepik_core::journal::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, ServerFrame};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message};

async fn read_http_json(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "provider closed before complete HTTP request");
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
            "index": 0,
            "id": call_id,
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

async fn spawn_mock_provider(
    responses: Vec<String>,
) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut bodies = Vec::with_capacity(responses.len());
        for body in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            bodies.push(read_http_json(&mut socket).await);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
        bodies
    });
    (base_url, task)
}

fn staged_daemon_config(state_dir: &Path, workspace: &Path, base_url: &str) -> DaemonConfig {
    // Write settings.json in the disposable KEPIK_HOME so endpoint resolution
    // uses the hermetic mock provider even if the developer shell exports
    // KEPIK_BASE_URL / KEPIK_API_KEY (settings.json > env > config).
    std::fs::write(
        state_dir.join("settings.json"),
        json!({
            "KEPIK_BASE_URL": base_url,
            "KEPIK_API_KEY": "isolated-staged-test",
        })
        .to_string(),
    )
    .expect("write hermetic settings.json");
    let mut config = DaemonConfig::loopback(state_dir);
    config.provider_base_url = base_url.to_owned();
    config.provider_api_key = "isolated-staged-test".to_owned();
    config
        .enable_staged_effects(workspace)
        .expect("enable staged effects on disposable workspace");
    config
}

async fn poll_turn_end(
    state_dir: &Path,
    session_id: &str,
) -> Vec<kepik_core::journal::JournalEvent> {
    for _ in 0..100 {
        // The daemon actor appends while the test reads; `read_all` refuses
        // with `WouldBlock` ("journal changed during I/O; retry after reload")
        // rather than return a torn snapshot. Retry, never unwrap.
        let events = match Journal::open_existing(state_dir, session_id)
            .and_then(|journal| journal.read_all())
        {
            Ok(events) => events,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            Err(error) => panic!("journal read failed: {error}"),
        };
        if events.iter().any(|event| event.kind() == Some("turn_end")) {
            return events;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("staged turn did not reach turn_end within deadline");
}

async fn wait_for_approval_gate<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(remaining, socket.next())
            .await
            .expect("timed out waiting for approve_request wire event")
            .expect("websocket closed before approve_request")
            .expect("websocket frame error");
        let Ok(text) = msg.to_text() else {
            continue;
        };
        if let Ok(ServerFrame::Event { event }) = serde_json::from_str::<ServerFrame>(text) {
            if event.event == "approve_request" {
                return event.payload;
            }
        }
    }
}

async fn send_rpc_ws<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>, req: RpcRequest)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    socket
        .send(Message::Text(serde_json::to_string(&req).unwrap().into()))
        .await
        .unwrap();
}

async fn next_rpc_response<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    req_id: &str,
) -> kepik_types::RpcResponse
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(remaining, socket.next())
            .await
            .expect("timed out waiting for rpc response")
            .expect("websocket closed")
            .expect("websocket error");
        let Ok(text) = msg.to_text() else {
            continue;
        };
        if let Ok(ServerFrame::Response { response }) = serde_json::from_str::<ServerFrame>(text) {
            if response.req_id == Some(json!(req_id)) {
                return response;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_write_and_edit_advertise_scoped_tools_require_approval_and_record_truthful_receipts(
) {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();

    // Default posture stays OFF and advertises no enabled tools.
    let default_state = tempdir().unwrap();
    let default_daemon = Daemon::new(DaemonConfig::loopback(default_state.path())).unwrap();
    let default_caps = default_daemon
        .handle_request(RpcRequest::new("caps-off", "capabilities", json!({})))
        .await
        .result
        .unwrap();
    assert_eq!(default_caps["effects_posture"], json!("off"));
    assert_eq!(default_caps["enabled_tools"], json!([]));
    assert_eq!(default_caps["effectful_tools_enabled"], json!(false));

    // Scripted provider:
    // 1. calls `write` on note.txt
    // 2. calls `edit` on note.txt
    // 3. returns final answer
    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-write-1",
            "write",
            &json!({"path": "note.txt", "content": "alpha\n"}),
        ),
        tool_call_sse(
            "prov-edit-1",
            "edit",
            &json!({"path": "note.txt", "old_str": "alpha\n", "new_str": "beta\n"}),
        ),
        answer_sse("wrote and edited note.txt"),
    ])
    .await;

    let daemon = Daemon::new(staged_daemon_config(
        state.path(),
        workspace.path(),
        &base_url,
    ))
    .expect("construct staged daemon");

    // Verify staged capabilities report
    let caps = daemon
        .handle_request(RpcRequest::new("caps-staged", "capabilities", json!({})))
        .await
        .result
        .unwrap();
    assert_eq!(caps["effects_posture"], json!("staged"));
    assert_eq!(
        caps["enabled_tools"],
        json!([
            "read",
            "edit",
            "write",
            "glob",
            "grep",
            "list_dir",
            "mcp_install"
        ])
    );
    assert_eq!(caps["approval_required_tools"], json!(["edit", "write"]));
    assert_eq!(caps["effects_ready"], json!(true));
    assert!(caps["effects_blocked_reason"].is_null());

    // Start WebSocket server and attach a client so we receive approve_request live.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(daemon.clone().serve_listener(listener));
    let (mut socket, _) = connect_async(format!("ws://{addr}")).await.unwrap();

    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "new-1",
            "new",
            json!({"cwd": workspace.path().to_string_lossy(), "model": "fixture-model"}),
        ),
    )
    .await;
    let new_resp = next_rpc_response(&mut socket, "new-1").await;
    assert!(new_resp.error.is_none(), "{new_resp:?}");
    let session_id = new_resp.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Start the turn.
    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "chat-1",
            "chat",
            json!({"session_id": session_id, "text": "write then edit note.txt"}),
        ),
    )
    .await;
    let chat_resp = next_rpc_response(&mut socket, "chat-1").await;
    assert!(chat_resp.error.is_none(), "{chat_resp:?}");

    // 1. Wait for `write` approval gate. Verify file does NOT exist yet before approval!
    let write_gate = wait_for_approval_gate(&mut socket).await;
    let write_gate_id = write_gate["gate_id"].as_str().unwrap().to_owned();
    assert!(
        !workspace.path().join("note.txt").exists(),
        "write must not execute before operator approval"
    );
    assert!(
        write_gate["fingerprint"]
            .as_str()
            .is_some_and(|fp| fp.starts_with("sha256:")),
        "approval gate must carry a bound fingerprint: {write_gate}"
    );

    // Approve the `write`.
    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "approve-write",
            "approve",
            json!({"approval_id": write_gate_id, "decision": "allow"}),
        ),
    )
    .await;
    let approve_write_resp = next_rpc_response(&mut socket, "approve-write").await;
    assert!(approve_write_resp.error.is_none(), "{approve_write_resp:?}");

    // 2. Wait for `edit` approval gate. Verify `write` landed and `edit` has NOT yet run!
    let edit_gate = wait_for_approval_gate(&mut socket).await;
    let edit_gate_id = edit_gate["gate_id"].as_str().unwrap().to_owned();
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
        "alpha\n",
        "write must have landed, and edit must wait for approval"
    );

    // Approve the `edit`.
    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "approve-edit",
            "approve",
            json!({"approval_id": edit_gate_id, "decision": "allow"}),
        ),
    )
    .await;
    let approve_edit_resp = next_rpc_response(&mut socket, "approve-edit").await;
    assert!(approve_edit_resp.error.is_none(), "{approve_edit_resp:?}");

    // Wait for turn completion and inspect provider payloads + journal.
    let events = poll_turn_end(state.path(), &session_id).await;
    let bodies = provider.await.unwrap();
    assert_eq!(
        bodies.len(),
        3,
        "initial + write continuation + edit continuation"
    );

    // Verify provider tool advertisement is the scoped set plus the always
    // approval-gated `mcp_install` config write.
    let advertised = bodies[0]["tools"].as_array().unwrap();
    let mut advertised_names = advertised
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    advertised_names.sort_unstable();
    assert_eq!(
        advertised_names,
        vec![
            "ask",
            "edit",
            "glob",
            "grep",
            "list_dir",
            "mcp_install",
            "read",
            "write"
        ]
    );
    for forbidden in ["exec", "proc", "fetch", "search", "scrape", "py"] {
        assert!(
            !advertised_names.iter().any(|name| name == forbidden),
            "forbidden tool {forbidden} was advertised"
        );
    }

    // Verify final file content after edit.
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
        "beta\n"
    );

    // Verify truthful receipts for both mutations: action -> effect_started -> tool_result.
    let receipt_kinds: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|event| {
            let kind = event.kind()?;
            if matches!(kind, "action" | "effect_started" | "tool_result") {
                let tool = event.get("tool").and_then(Value::as_str).unwrap_or("");
                Some((kind, tool))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        receipt_kinds,
        vec![
            ("action", "write"),
            ("effect_started", "write"),
            ("tool_result", "write"),
            ("action", "edit"),
            ("effect_started", "edit"),
            ("tool_result", "edit"),
        ],
        "truthful journal receipt sequence for write and edit"
    );

    // Verify bound approval records exist in the journal with context_digest.
    let approve_requests: Vec<_> = events
        .iter()
        .filter(|event| event.kind() == Some("approve_request"))
        .collect();
    assert_eq!(approve_requests.len(), 2);
    for req in approve_requests {
        assert!(
            req.get("context_digest")
                .and_then(Value::as_str)
                .is_some_and(|digest| digest.starts_with("sha256:")),
            "approve_request must record context_digest: {req:?}"
        );
        assert!(
            req.get("context").is_some_and(Value::is_object),
            "approve_request must record material ApprovalContext: {req:?}"
        );
    }

    server.abort();
}

async fn wait_for_live_approval(
    events: &mut tokio::sync::broadcast::Receiver<kepik_types::WireEvent>,
) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.expect("receive daemon event");
            if event.event == "approve_request" {
                return event.payload;
            }
        }
    })
    .await
    .expect("timed out waiting for a staged approval request")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_refuses_family_allow_and_keeps_approval_per_effect() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let note = workspace.path().join("note.txt");
    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-write-once",
            "write",
            &json!({"path": "note.txt", "content": "alpha\n"}),
        ),
        tool_call_sse(
            "prov-edit-next",
            "edit",
            &json!({"path": "note.txt", "old_str": "alpha\n", "new_str": "beta\n"}),
        ),
        answer_sse("wrote note.txt; edit was denied"),
    ])
    .await;
    let daemon = Daemon::new(staged_daemon_config(
        state.path(),
        workspace.path(),
        &base_url,
    ))
    .unwrap();
    let mut live = daemon.subscribe_events();
    let new = daemon
        .handle_request(RpcRequest::new(
            "new-once",
            "new",
            json!({"cwd": workspace.path().to_string_lossy(), "model": "fixture-model"}),
        ))
        .await;
    assert!(new.error.is_none(), "{new:?}");
    let session_id = new.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let chat = daemon
        .handle_request(RpcRequest::new(
            "chat-once",
            "chat",
            json!({"session_id": session_id, "text": "write then edit note.txt"}),
        ))
        .await;
    assert!(chat.error.is_none(), "{chat:?}");

    let decision = |id: &str, gate: &Value, choice: &str| {
        RpcRequest::new(
            id,
            "approve",
            json!({"approval_id": gate["gate_id"], "decision": choice}),
        )
    };
    let write_gate = wait_for_live_approval(&mut live).await;
    let refused = daemon
        .handle_request(decision("family-write", &write_gate, "allow_family"))
        .await;
    assert!(refused.result.is_none(), "{refused:?}");
    let error = refused.error.expect("family allow must be refused");
    assert_eq!(error.code, "approve");
    assert_eq!(
        error.message,
        "family allow is not permitted; approve each effect individually"
    );
    assert!(
        !note.exists(),
        "the refused decision must not write the file"
    );
    let pending_events = Journal::open_existing(state.path(), &session_id)
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        !pending_events.iter().any(|event| matches!(
            event.kind(),
            Some("approve_response" | "action" | "effect_started" | "tool_result")
        )),
        "the refusal must not settle the gate or write an effect receipt"
    );

    // The same binding still accepts a one-shot decision.
    let allowed = daemon
        .handle_request(decision("allow-write", &write_gate, "allow"))
        .await;
    assert!(allowed.error.is_none(), "{allowed:?}");
    assert_eq!(allowed.result.unwrap()["accepted"], json!(true));

    let edit_gate = wait_for_live_approval(&mut live).await;
    assert_ne!(edit_gate["gate_id"], write_gate["gate_id"]);
    let written = std::fs::read(&note).unwrap();
    assert_eq!(written.as_slice(), b"alpha\n", "edit must still be pending");
    let denied = daemon
        .handle_request(decision("deny-edit", &edit_gate, "deny"))
        .await;
    assert!(denied.error.is_none(), "{denied:?}");
    assert_eq!(denied.result.unwrap()["accepted"], json!(true));

    let events = poll_turn_end(state.path(), &session_id).await;
    assert_eq!(provider.await.unwrap().len(), 3);
    assert_eq!(std::fs::read(&note).unwrap(), written);

    let decisions = events
        .iter()
        .filter(|event| event.kind() == Some("approve_response"))
        .map(|event| {
            (
                event.get("approval_id"),
                event.get("decision").and_then(Value::as_str),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        decisions,
        vec![
            (Some(&write_gate["gate_id"]), Some("allow")),
            (Some(&edit_gate["gate_id"]), Some("deny")),
        ]
    );
    let starts = events
        .iter()
        .filter(|event| event.kind() == Some("effect_started"))
        .map(|event| event.get("call_id"))
        .collect::<Vec<_>>();
    assert_eq!(starts, vec![Some(&write_gate["call_id"])]);
    let results = events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
        .map(|event| {
            (
                event.get("call_id"),
                event.get("status").and_then(Value::as_str),
                event.get("executed").and_then(Value::as_bool),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        results,
        vec![
            (Some(&write_gate["call_id"]), Some("succeeded"), Some(true)),
            (Some(&edit_gate["call_id"]), Some("denied"), Some(false)),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_denied_write_and_edit_leave_files_untouched_and_zero_effect_started() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("existing.txt"), "keep-me\n").unwrap();

    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-write-deny",
            "write",
            &json!({"path": "never.txt", "content": "should not be written"}),
        ),
        tool_call_sse(
            "prov-edit-deny",
            "edit",
            &json!({"path": "existing.txt", "old_str": "keep-me\n", "new_str": "clobbered\n"}),
        ),
        answer_sse("both mutations were denied"),
    ])
    .await;

    let daemon = Daemon::new(staged_daemon_config(
        state.path(),
        workspace.path(),
        &base_url,
    ))
    .expect("construct staged daemon");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(daemon.clone().serve_listener(listener));
    let (mut socket, _) = connect_async(format!("ws://{addr}")).await.unwrap();

    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "new-deny",
            "new",
            json!({"cwd": workspace.path().to_string_lossy(), "model": "fixture-model"}),
        ),
    )
    .await;
    let session_id = next_rpc_response(&mut socket, "new-deny")
        .await
        .result
        .unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "chat-deny",
            "chat",
            json!({"session_id": session_id, "text": "try writing and editing"}),
        ),
    )
    .await;
    assert!(next_rpc_response(&mut socket, "chat-deny")
        .await
        .error
        .is_none());

    // Deny write
    let write_gate = wait_for_approval_gate(&mut socket).await;
    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "deny-write",
            "approve",
            json!({"approval_id": write_gate["gate_id"], "decision": "deny"}),
        ),
    )
    .await;
    assert!(next_rpc_response(&mut socket, "deny-write")
        .await
        .error
        .is_none());

    // Deny edit
    let edit_gate = wait_for_approval_gate(&mut socket).await;
    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "deny-edit",
            "approve",
            json!({"approval_id": edit_gate["gate_id"], "decision": "deny"}),
        ),
    )
    .await;
    assert!(next_rpc_response(&mut socket, "deny-edit")
        .await
        .error
        .is_none());

    let events = poll_turn_end(state.path(), &session_id).await;
    let _bodies = provider.await.unwrap();

    // Files untouched
    assert!(!workspace.path().join("never.txt").exists());
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("existing.txt")).unwrap(),
        "keep-me\n"
    );

    // Zero effect_started rows; two action + denied tool_result pairs
    assert!(
        !events
            .iter()
            .any(|event| event.kind() == Some("effect_started")),
        "denied mutations must never emit effect_started"
    );
    let results: Vec<_> = events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
        .collect();
    assert_eq!(results.len(), 2);
    for result in results {
        assert_eq!(result.get("status"), Some(&json!("denied")), "{result:?}");
        assert_eq!(result.get("executed"), Some(&json!(false)), "{result:?}");
    }

    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_exec_is_refused_before_policy_with_zero_effect_started_and_no_approval_prompt() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();

    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-exec-1",
            "exec",
            &json!({"cmd": "echo should-not-run"}),
        ),
        answer_sse("exec was refused"),
    ])
    .await;

    let daemon = Daemon::new(staged_daemon_config(
        state.path(),
        workspace.path(),
        &base_url,
    ))
    .expect("construct staged daemon");

    let session_id = daemon
        .handle_request(RpcRequest::new(
            "new-exec",
            "new",
            json!({"cwd": workspace.path().to_string_lossy(), "model": "fixture-model"}),
        ))
        .await
        .result
        .unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let chat_resp = daemon
        .handle_request(RpcRequest::new(
            "chat-exec",
            "chat",
            json!({"session_id": session_id, "text": "run shell command"}),
        ))
        .await;
    assert!(chat_resp.error.is_none(), "{chat_resp:?}");

    let events = poll_turn_end(state.path(), &session_id).await;
    let bodies = provider.await.unwrap();
    assert_eq!(bodies.len(), 2);

    // Zero approval requests and zero effect_started rows for forbidden exec
    assert!(
        !events
            .iter()
            .any(|event| event.kind() == Some("approve_request")),
        "forbidden exec must be refused before policy/approval"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind() == Some("effect_started")),
        "forbidden exec must emit zero effect_started rows"
    );

    let receipt_kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| {
            let kind = event.kind()?;
            matches!(kind, "action" | "effect_started" | "tool_result").then_some(kind)
        })
        .collect();
    assert_eq!(receipt_kinds, vec!["action", "tool_result"]);

    let result = events
        .iter()
        .find(|event| event.kind() == Some("tool_result"))
        .expect("refusal tool_result");
    assert_eq!(result.get("tool"), Some(&json!("exec")));
    assert_eq!(result.get("status"), Some(&json!("not_executed")));
    assert_eq!(result.get("executed"), Some(&json!(false)));
    assert!(result
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .contains("not enabled in the staged effects posture"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_refuses_session_workspace_outside_disposable_root() {
    let state = tempdir().unwrap();
    let staged_root = tempdir().unwrap();
    let outside_dir = tempdir().unwrap();

    let daemon = Daemon::new(staged_daemon_config(
        state.path(),
        staged_root.path(),
        "http://127.0.0.1:9",
    ))
    .expect("construct staged daemon");

    let session_id = daemon
        .handle_request(RpcRequest::new(
            "new-outside",
            "new",
            json!({"cwd": outside_dir.path().to_string_lossy(), "model": "fixture-model"}),
        ))
        .await
        .result
        .unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let chat_resp = daemon
        .handle_request(RpcRequest::new(
            "chat-outside",
            "chat",
            json!({"session_id": session_id, "text": "try outside root"}),
        ))
        .await;
    let error = chat_resp
        .error
        .expect("session outside disposable root must be refused");
    assert!(
        error
            .message
            .contains("inside the disposable effects workspace"),
        "{error:?}"
    );
}

//! End-to-end integration tests for the project effects posture.
//!
//! Uses a hermetic mock OpenAI SSE provider over loopback TCP and disposable
//! `tempdir` state/workspace roots (never `~/.kern` or the repository).
//!
//! Proves:
//! 1. A project-posture daemon advertises `{read, edit, write}` and NO
//!    approval-required tools.
//! 2. `write` inside the launch directory executes without an approval gate
//!    and records truthful journal receipts (`action` -> `effect_started` ->
//!    `tool_result`, `executed: true`).
//! 3. `fetch` is refused before policy: `action` + `tool_result`
//!    (`executed: false`), with no effect-start or approval rows.
//! 4. A different workspace is refused on creation and on resuming a session.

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

fn project_daemon_config(state_dir: &Path, project: &Path, base_url: &str) -> DaemonConfig {
    // Write settings.json in the disposable KEPIK_HOME so endpoint resolution
    // uses the hermetic mock provider even if the developer shell exports
    // KEPIK_BASE_URL / KEPIK_API_KEY (settings.json > env > config).
    std::fs::write(
        state_dir.join("settings.json"),
        json!({
            "KEPIK_BASE_URL": base_url,
            "KEPIK_API_KEY": "isolated-project-test",
        })
        .to_string(),
    )
    .expect("write hermetic settings.json");
    let mut config = DaemonConfig::loopback(state_dir);
    config.provider_base_url = base_url.to_owned();
    config.provider_api_key = "isolated-project-test".to_owned();
    config.enable_project_effects(project).unwrap();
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
    panic!("project turn did not reach turn_end within deadline");
}

async fn send_rpc_ws<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>, req: RpcRequest)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    socket
        .send(Message::Text(serde_json::to_string(&req).unwrap()))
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
async fn project_write_needs_no_approval_and_records_receipts() {
    let state = tempdir().unwrap();
    let project = tempdir().unwrap();

    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-project-write",
            "write",
            &json!({"path": "note.txt", "content": "alpha\n"}),
        ),
        answer_sse("wrote note.txt"),
    ])
    .await;

    let daemon = Daemon::new(project_daemon_config(
        state.path(),
        project.path(),
        &base_url,
    ))
    .expect("construct project daemon");

    // The project posture advertises the workspace mutation set and asks for
    // no per-effect approval.
    let caps = daemon.capabilities_report();
    assert_eq!(caps["effects_posture"], json!("project"));
    assert_eq!(caps["tools_posture"], json!("project"));
    assert_eq!(
        caps["enabled_tools"],
        if cfg!(target_os = "linux") || (cfg!(windows) && caps["sandbox"]["available"] == true) {
            json!(["read", "edit", "write", "glob", "grep", "list_dir", "exec"])
        } else {
            json!(["read", "edit", "write", "glob", "grep", "list_dir"])
        }
    );
    assert_eq!(caps["approval_required_tools"], json!([]));
    assert_eq!(
        caps["effect_families"],
        if cfg!(target_os = "linux") || (cfg!(windows) && caps["sandbox"]["available"] == true) {
            json!(["workspace:rw", "workspace:rw+process"])
        } else {
            json!(["workspace:rw"])
        }
    );
    assert_eq!(caps["effects_ready"], json!(true));
    assert!(caps["effects_workspace"].is_null());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(daemon.clone().serve_listener(listener));
    let (mut socket, _) = connect_async(format!("ws://{addr}")).await.unwrap();

    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "new-project",
            "new",
            json!({"cwd": project.path().to_string_lossy(), "model": "fixture-model"}),
        ),
    )
    .await;
    let new_resp = next_rpc_response(&mut socket, "new-project").await;
    assert!(new_resp.error.is_none(), "{new_resp:?}");
    let session_id = new_resp.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    send_rpc_ws(
        &mut socket,
        RpcRequest::new(
            "chat-project",
            "chat",
            json!({"session_id": session_id, "text": "write note.txt"}),
        ),
    )
    .await;
    let chat_resp = next_rpc_response(&mut socket, "chat-project").await;
    assert!(chat_resp.error.is_none(), "{chat_resp:?}");

    let events = poll_turn_end(state.path(), &session_id).await;
    let bodies = provider.await.unwrap();
    assert_eq!(bodies.len(), 2, "initial turn + final answer continuation");

    // The write landed inside the session workspace without any approval.
    assert_eq!(
        std::fs::read_to_string(project.path().join("note.txt")).unwrap(),
        "alpha\n"
    );

    // Truthful receipts for the approval-free mutation.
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
        ],
        "project write keeps action -> effect_started -> tool_result"
    );

    let result = events
        .iter()
        .find(|event| event.kind() == Some("tool_result"))
        .expect("write tool_result");
    assert_eq!(result.get("tool"), Some(&json!("write")));
    assert_eq!(result.get("status"), Some(&json!("succeeded")));
    assert_eq!(result.get("executed"), Some(&json!(true)));

    // The project posture never opens or settles an approval gate.
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.kind(), Some("approve_request" | "approve_response"))),
        "the project posture must never open or settle an approval gate"
    );

    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_fetch_is_refused_before_policy_with_no_effect_and_no_gate() {
    let state = tempdir().unwrap();
    let project = tempdir().unwrap();

    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse(
            "prov-project-fetch",
            "fetch",
            &json!({"url": "https://example.invalid/"}),
        ),
        answer_sse("fetch was refused"),
    ])
    .await;

    let daemon = Daemon::new(project_daemon_config(
        state.path(),
        project.path(),
        &base_url,
    ))
    .expect("construct project daemon");

    let session_id = daemon
        .handle_request(RpcRequest::new(
            "new-exec-project",
            "new",
            json!({"cwd": project.path().to_string_lossy(), "model": "fixture-model"}),
        ))
        .await
        .result
        .unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let chat_resp = daemon
        .handle_request(RpcRequest::new(
            "chat-exec-project",
            "chat",
            json!({"session_id": session_id, "text": "run a shell command"}),
        ))
        .await;
    assert!(chat_resp.error.is_none(), "{chat_resp:?}");

    let events = poll_turn_end(state.path(), &session_id).await;
    let bodies = provider.await.unwrap();
    assert_eq!(bodies.len(), 2);

    // A refusal must neither start an effect nor open an approval gate.
    assert!(
        !events
            .iter()
            .any(|event| event.kind() == Some("effect_started")),
        "forbidden fetch must emit zero effect_started rows"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind() == Some("approve_request")),
        "forbidden fetch must be refused before policy/approval"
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
    assert_eq!(result.get("tool"), Some(&json!("fetch")));
    assert_ne!(result.get("status"), Some(&json!("succeeded")));
    assert_eq!(result.get("executed"), Some(&json!(false)));
    assert!(
        result
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("not enabled in the project effects posture"),
        "{result:?}"
    );
}

#[tokio::test]
async fn project_refuses_new_session_in_an_unrelated_directory() {
    let state = tempdir().unwrap();
    let project = tempdir().unwrap();
    let unrelated = tempdir().unwrap();
    let daemon = Daemon::new(project_daemon_config(
        state.path(),
        project.path(),
        "http://127.0.0.1:9",
    ))
    .expect("construct project daemon");

    let response = daemon
        .handle_request(RpcRequest::new(
            "new-unrelated",
            "new",
            json!({"cwd": unrelated.path().to_string_lossy(), "model": "fixture-model"}),
        ))
        .await;
    let error = response.error.expect("unrelated workspace must be refused");
    assert!(error.message.contains("launch directory"), "{error:?}");
    assert_eq!(
        std::fs::read_dir(state.path().join("sessions"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn project_refuses_to_run_a_session_from_another_workspace() {
    let state = tempdir().unwrap();
    let project = tempdir().unwrap();
    let other = tempdir().unwrap();
    let session_id = "s_previous_project";
    Journal::create_session(
        state.path(),
        session_id,
        other.path(),
        None,
        "fixture-model",
    )
    .expect("seed a session from a previous launch");
    let daemon = Daemon::new(project_daemon_config(
        state.path(),
        project.path(),
        "http://127.0.0.1:9",
    ))
    .expect("construct project daemon");

    let response = daemon
        .handle_request(RpcRequest::new(
            "chat-other-project",
            "chat",
            json!({"session_id": session_id, "text": "review the project"}),
        ))
        .await;
    let error = response.error.expect("a different project must be refused");
    assert!(error.message.contains("launch directory"), "{error:?}");
    let rows = Journal::open_existing(state.path(), session_id)
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(rows.len(), 1, "refusal must not start a turn");
    assert_eq!(rows[0].kind(), Some("meta"));
}

/// A real tool round-trip, without a remote model or credentials.
#[cfg(windows)]
#[tokio::test]
async fn windows_project_exec_reaches_model_and_returns_a_receipt() {
    let status = kepik_core::SandboxStatus::windows();
    if !status.available {
        assert!(
            std::env::var_os("KEPIK_MXC_REQUIRED").is_none(),
            "{status:?}"
        );
        return;
    }
    let state = tempdir().unwrap();
    let project = tempdir().unwrap();
    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse("prov-mxc", "exec", &json!({
            "cmd":"Set-Content -Encoding ASCII -Path result.txt -Value (6*7); Get-Content result.txt",
            "cited_paths":["result.txt"]
        })),
        answer_sse("The result is 42."),
    ]).await;
    let daemon = Daemon::new(project_daemon_config(
        state.path(),
        project.path(),
        &base_url,
    ))
    .unwrap();
    let caps = daemon.capabilities_report();
    assert_eq!(caps["sandbox"]["kind"], "windows_mxc");
    assert_eq!(caps["sandbox"]["network"], "isolated");
    let session = daemon
        .handle_request(RpcRequest::new(
            "new-mxc",
            "new",
            json!({"cwd":project.path(), "model":"fixture-model"}),
        ))
        .await
        .result
        .unwrap();
    let sid = session["session"]["session_id"].as_str().unwrap();
    let response = daemon
        .handle_request(RpcRequest::new(
            "chat-mxc",
            "chat",
            json!({"session_id":sid,"text":"Calculate 6 times 7 in the project."}),
        ))
        .await;
    assert!(response.error.is_none(), "{response:?}");
    let bodies = tokio::time::timeout(Duration::from_secs(30), provider)
        .await
        .unwrap()
        .unwrap();
    let events = poll_turn_end(state.path(), sid).await;
    assert!(bodies[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "exec"
            && t["function"]["description"]
                .as_str()
                .unwrap()
                .contains("PowerShell")));
    assert!(bodies[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role"] == "tool" && m["content"].as_str().unwrap().contains("42")));
    assert_eq!(
        std::fs::read_to_string(project.path().join("result.txt"))
            .unwrap()
            .trim(),
        "42"
    );
    // Same exact terminal-receipt matching as the network test: a failed
    // result also carries executed=true, so match the exec receipt fully.
    assert!(events.iter().any(|e| {
        e.kind() == Some("tool_result")
            && e.get("tool") == Some(&json!("exec"))
            && e.get("status") == Some(&json!("succeeded"))
            && e.get("executed") == Some(&json!(true))
            && e.get("exit_code") == Some(&json!(0))
            && e.get("meta").and_then(|meta| meta.get("exit_code")) == Some(&json!(0))
            && e.get("timed_out") == Some(&json!(false))
            && e.get("cancelled") == Some(&json!(false))
            && e.get("meta").and_then(|meta| meta.get("timed_out")) == Some(&json!(false))
            && e.get("meta").and_then(|meta| meta.get("cancelled")) == Some(&json!(false))
    }));
}

/// Vertical network proof: a daemon configured KEPIK_EXEC_NET=full
/// advertises the enabled network to the model, and an ordinary exec
/// (no per-call network argument) reaches a loopback server inside the
/// real MXC container. The loopback server terminates on a stop flag so
/// a refused network can never hang the test.
#[cfg(windows)]
#[tokio::test]
async fn windows_project_full_network_exec_reaches_loopback() {
    let status = kepik_core::SandboxStatus::windows_for_mode(kepik_core::NetworkMode::Full);
    if !status.available {
        assert!(
            std::env::var_os("KEPIK_MXC_REQUIRED").is_none(),
            "{status:?}"
        );
        return;
    }
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc as StdArc;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = StdArc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        // 30 s self-deadline: termination is guaranteed even if the test
        // panics before setting the stop flag.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !server_stop.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\nmxc-network-ok",
                    );
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    let state = tempdir().unwrap();
    let project = tempdir().unwrap();
    let (base_url, provider) = spawn_mock_provider(vec![
        tool_call_sse("prov-fullnet", "exec", &json!({
            "cmd": format!("$c=(Invoke-WebRequest -UseBasicParsing http://127.0.0.1:{port}/).Content; if ($c -is [byte[]]) {{ [Console]::Write([Text.Encoding]::UTF8.GetString($c)) }} else {{ [Console]::Write($c) }}")
        })),
        answer_sse("The loopback marker came back."),
    ]).await;
    let mut config = project_daemon_config(state.path(), project.path(), &base_url);
    config.set_sandbox_exec_net(kepik_core::NetworkMode::Full);
    let daemon = Daemon::new(config).unwrap();
    let caps = daemon.capabilities_report();
    assert_eq!(caps["sandbox"]["network"], "full");
    assert!(
        caps["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("network is enabled"),
        "{caps:?}"
    );
    let session = daemon
        .handle_request(RpcRequest::new(
            "new-fullnet",
            "new",
            json!({"cwd": project.path(), "model": "fixture-model"}),
        ))
        .await
        .result
        .unwrap();
    let sid = session["session"]["session_id"].as_str().unwrap();
    let response = daemon
        .handle_request(RpcRequest::new(
            "chat-fullnet",
            "chat",
            json!({"session_id": sid, "text": "Fetch the loopback marker."}),
        ))
        .await;
    assert!(response.error.is_none(), "{response:?}");
    let bodies = tokio::time::timeout(Duration::from_secs(30), provider)
        .await
        .unwrap()
        .unwrap();
    let events = poll_turn_end(state.path(), sid).await;
    stop.store(true, Ordering::SeqCst);
    let _ = server.join();
    assert!(bodies[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "exec"
            && t["function"]["description"]
                .as_str()
                .unwrap()
                .contains("network enabled by operator configuration")));
    assert!(bodies[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role"] == "tool" && m["content"].as_str().unwrap().contains("mxc-network-ok")));
    // The terminal receipt must be the exec's own succeeded receipt —
    // a failed result also carries executed=true, so match it exactly.
    assert!(events.iter().any(|e| {
        e.kind() == Some("tool_result")
            && e.get("tool") == Some(&json!("exec"))
            && e.get("status") == Some(&json!("succeeded"))
            && e.get("executed") == Some(&json!(true))
            && e.get("exit_code") == Some(&json!(0))
            && e.get("meta").and_then(|meta| meta.get("exit_code")) == Some(&json!(0))
            && e.get("timed_out") == Some(&json!(false))
            && e.get("cancelled") == Some(&json!(false))
            && e.get("meta").and_then(|meta| meta.get("timed_out")) == Some(&json!(false))
            && e.get("meta").and_then(|meta| meta.get("cancelled")) == Some(&json!(false))
    }));
}

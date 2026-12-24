//! WebSocket coverage for the vNext swarm boundary and live DeepThink telemetry.
//! The chat path now routes an enabled run adaptively and binds per-run scratch;
//! this fixture retains direct ingress coverage for the remaining public events.

use futures_util::{SinkExt, StreamExt};
use kepik_core::tools::scratch_cas::{ScratchError, ScratchLimits, SessionScratch};
use kepik_core::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, RpcResponse, ServerFrame, SwarmBudget, WireEvent};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{timeout, timeout_at, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const DEADLINE: Duration = Duration::from_secs(10);
const MODEL: &str = "fixture-model";

struct Socket {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    events: Vec<WireEvent>,
    shutdown: oneshot::Sender<()>,
    server: JoinHandle<std::io::Result<()>>,
}

impl Socket {
    async fn connect(daemon: &Daemon) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown, stop) = oneshot::channel();
        let server = tokio::spawn(daemon.clone().serve_listener_until(
            listener,
            async {
                let _ = stop.await;
            },
            DEADLINE,
        ));
        let (stream, _) = timeout(DEADLINE, connect_async(format!("ws://{addr}")))
            .await
            .expect("WebSocket handshake timed out")
            .unwrap();
        Self {
            stream,
            events: Vec::new(),
            shutdown,
            server,
        }
    }

    async fn next_frame(&mut self, deadline: Instant) -> ServerFrame {
        loop {
            let message = timeout_at(deadline, self.stream.next())
                .await
                .unwrap_or_else(|_| panic!("WebSocket timed out; received {:?}", self.events))
                .expect("WebSocket closed")
                .expect("WebSocket read failed");
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).expect("parse daemon frame");
            }
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> RpcResponse {
        let deadline = Instant::now() + DEADLINE;
        let request = RpcRequest::new(method, method, params);
        timeout_at(
            deadline,
            self.stream.send(Message::Text(
                serde_json::to_string(&request).unwrap().into(),
            )),
        )
        .await
        .expect("RPC send timed out")
        .unwrap();
        loop {
            match self.next_frame(deadline).await {
                ServerFrame::Response { response } => {
                    assert_eq!(response.req_id, Some(json!(method)));
                    return response;
                }
                ServerFrame::Event { event } => self.events.push(event),
                frame => panic!("unexpected frame waiting for {method}: {frame:?}"),
            }
        }
    }

    async fn event(&mut self, kind: &str) -> WireEvent {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(event) = self.events.iter().find(|event| event.event == kind) {
                return event.clone();
            }
            match self.next_frame(deadline).await {
                ServerFrame::Event { event } => self.events.push(event),
                frame => panic!("unexpected frame waiting for {kind}: {frame:?}"),
            }
        }
    }

    async fn new_session(&mut self, workspace: &Path, session_id: &str) {
        let result = success(
            self.rpc(
                "new",
                json!({"cwd": workspace, "session_id": session_id, "model": MODEL}),
            )
            .await,
        );
        assert_eq!(result["session"]["session_id"], session_id);
        assert_eq!(result["attached"], true);
    }

    async fn stop(self) {
        drop(self.stream);
        self.shutdown.send(()).unwrap();
        timeout(DEADLINE, self.server)
            .await
            .expect("daemon shutdown timed out")
            .unwrap()
            .unwrap();
    }
}

fn success(response: RpcResponse) -> Value {
    assert!(response.error.is_none(), "{response:?}");
    response.result.expect("successful RPC result")
}

#[tokio::test]
async fn swarm_websocket_enforces_leases_and_budget_before_journaling() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config.provider_base_url.clear();
    config.provider_api_key.clear();
    let daemon = Daemon::new(config).unwrap();
    let mut socket = Socket::connect(&daemon).await;
    let session_id = "swarm-session";
    socket.new_session(workspace.path(), session_id).await;

    let spawn = |handle: &str, prefix: &str, depth: u8| {
        json!({
            "session_id": session_id,
            "handle": handle,
            "task": "Inspect the assigned fixture scope",
            "model": MODEL,
            "depth": depth,
            "budget": SwarmBudget::new(2, 4, 5_000, 10).unwrap(),
            "lease": {"subagent_id": handle, "prefix": prefix, "access_mode": "read_write", "issued_seq": 1},
        })
    };
    let first = success(
        socket
            .rpc("subagent_spawn", spawn("alpha", "fixtures", 1))
            .await,
    );
    assert_eq!(first["accepted"], true);
    let event = socket.event("subagent_spawn").await;
    assert_eq!(event.session_id, session_id);
    assert_eq!(event.handle.as_deref(), Some("alpha"));
    assert_eq!(event.event_n, first["event_n"].as_u64());

    let refused = |response: RpcResponse, message: &str| {
        assert!(response.result.is_none(), "{response:?}");
        let error = response.error.unwrap();
        assert_eq!(error.code, "subagent_spawn");
        assert!(error.message.contains(message), "{error:?}");
    };
    refused(
        socket
            .rpc("subagent_spawn", spawn("overlap", "fixtures/nested", 1))
            .await,
        "territory lease conflict",
    );
    refused(
        socket
            .rpc("subagent_spawn", spawn("too-deep", "deep", 3))
            .await,
        "depth 3 exceeds hard limit 2",
    );
    let mut invalid_budget = spawn("invalid-budget", "budget", 1);
    invalid_budget["budget"]["max_children"] = json!(5);
    refused(
        socket.rpc("subagent_spawn", invalid_budget).await,
        "max_children 5 exceeds hard limit 4",
    );
    for (handle, count) in [("beta", 2), ("gamma", 3), ("delta", 4)] {
        let accepted = success(socket.rpc("subagent_spawn", spawn(handle, handle, 1)).await);
        assert_eq!(accepted["active_children"], count);
    }
    refused(
        socket
            .rpc("subagent_spawn", spawn("fifth", "fifth", 1))
            .await,
        "live child limit reached",
    );

    let rows = Journal::open_existing(state.path(), session_id)
        .unwrap()
        .read_all()
        .unwrap();
    let spawns: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("subagent_spawn"))
        .collect();
    assert_eq!(
        spawns
            .iter()
            .map(|row| row.get("handle").unwrap().as_str().unwrap())
            .collect::<Vec<_>>(),
        ["alpha", "beta", "gamma", "delta"]
    );
    assert_eq!(spawns[0].n(), first["journal_n"].as_u64());
    socket.stop().await;
}

async fn read_http_json(socket: &mut TcpStream) -> Value {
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

async fn spawn_mock_provider(resume: oneshot::Receiver<()>) -> (String, JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let responses = [
        [
            json!({"choices": [{"delta": {"tool_calls": [
                {"index": 0, "id": "read-1", "function": {"name": "read", "arguments": json!({"path": "fixture.txt"}).to_string()}},
                {"index": 1, "id": "write-1", "function": {"name": "write", "arguments": json!({"path": "unexpected.txt", "content": "must not be written"}).to_string()}}
            ]}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        ],
        [
            json!({"choices": [{"delta": {"content": "Fixture checked."}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        ],
    ];
    let task = tokio::spawn(async move {
        let mut resume = Some(resume);
        let mut bodies = Vec::new();
        for response in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            bodies.push(read_http_json(&mut socket).await);
            if let Some(resume) = resume.take() {
                resume
                    .await
                    .expect("release provider after telemetry assertions");
            }
            let mut body = String::new();
            for frame in response {
                body.push_str(&format!("data: {frame}\n\n"));
            }
            body.push_str("data: [DONE]\n\n");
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

#[tokio::test]
async fn deepthink_chat_projects_each_configured_depth_and_actor_telemetry_over_websocket() {
    for depth in ["D0", "D1", "D2", "D3"] {
        check_deepthink_chat(depth).await;
    }
}

async fn check_deepthink_chat(depth: &str) {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let scratch = tempdir().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "fixture bytes\n").unwrap();
    let (release_provider, resume) = oneshot::channel();
    let (base_url, provider) = spawn_mock_provider(resume).await;
    std::fs::write(
        state.path().join("settings.json"),
        json!({
            "KEPIK_BASE_URL": base_url,
            "KEPIK_API_KEY": "fixture-key",
        })
        .to_string(),
    )
    .unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config.provider_base_url = base_url;
    config.provider_api_key = "fixture-key".into();
    config.enable_staged_effects(workspace.path()).unwrap();
    config
        .configure_deepthink(true, depth, Some(scratch.path().to_path_buf()))
        .unwrap();
    let daemon = Daemon::new(config).unwrap();
    let mut socket = Socket::connect(&daemon).await;
    let session_id = format!("deepthink-{depth}");
    socket.new_session(workspace.path(), &session_id).await;
    success(
        socket
            .rpc(
                "chat",
                json!({"session_id": session_id, "text": "Inspect fixture.txt"}),
            )
            .await,
    );

    let route = socket.event("dt_route").await;
    let phase = socket.event("dt_phase").await;
    let run = route.payload["run"]
        .as_str()
        .filter(|run| !run.is_empty())
        .unwrap();
    assert_eq!(route.payload["depth"], depth);
    assert_eq!(phase.payload["depth"], depth);
    assert_eq!(phase.payload["run"], run);
    assert_eq!(phase.payload["phase"], "frame");
    assert_eq!(phase.payload["effects_scope"], "none");
    assert!(daemon.is_deepthink_thinking_locked(&session_id));
    let mut journal = Journal::open_existing(state.path(), &session_id).unwrap();
    let mut previous = 0;
    for frame in [&route, &phase] {
        assert_eq!(frame.session_id, session_id);
        let seq = frame.event_n.expect("live event sequence");
        assert!(seq > previous, "out of order: {frame:?}");
        previous = seq;
    }

    // Inject observations while the actual chat turn is still in Frame. This
    // checks actor validation, journal persistence, and WebSocket delivery,
    // not whether the engine generates these observations from chat.
    for (kind, payload) in [
        (
            "dt_candidate",
            json!({"run": run, "cid": "candidate-1", "claim": "Fixture is empty", "future_field": "preserved"}),
        ),
        (
            "dt_probe",
            json!({"run": run, "probe_id": "probe-1", "cid": "candidate-1", "verdict": "refuted", "summary": "Fixture contains text"}),
        ),
        (
            "dt_nullspace",
            json!({"run": run, "tag": "fixture-scope", "branch": "candidate-1", "reason": "Other files were not examined"}),
        ),
    ] {
        let accepted = timeout(
            DEADLINE,
            daemon.emit_deepthink_event(&session_id, kind, payload.clone()),
        )
        .await
        .unwrap()
        .unwrap();
        let frame = socket.event(kind).await;
        assert_eq!(frame.session_id, session_id);
        let seq = frame.event_n.expect("live event sequence");
        assert!(seq > previous, "out of order: {frame:?}");
        previous = seq;
        assert_eq!(accepted["event_n"], seq);
        let journal_n = accepted["journal_n"].as_u64().unwrap();
        journal.refresh().unwrap();
        let durable = journal
            .read_all()
            .unwrap()
            .into_iter()
            .find(|row| row.n() == Some(journal_n))
            .expect("telemetry already persisted");
        assert_eq!(durable.kind(), Some(kind));
        for (key, value) in payload.as_object().unwrap() {
            assert_eq!(&frame.payload[key], value, "wire: {kind}.{key}");
            assert_eq!(durable.get(key), Some(value), "journal: {kind}.{key}");
        }
    }

    release_provider.send(()).unwrap();
    let end = socket.event("turn_end").await;
    assert_eq!(end.payload["status"], "done");
    let bodies = timeout(DEADLINE, provider)
        .await
        .expect("provider scripts timed out")
        .unwrap();
    assert_eq!(bodies.len(), 2);
    for body in &bodies {
        let mut tools: Vec<_> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        tools.sort_unstable();
        assert_eq!(
            tools,
            ["ask", "glob", "grep", "list_dir", "mcp_install", "read"]
        );
    }
    assert!(!socket
        .events
        .iter()
        .any(|event| event.event == "approve_request"));
    assert!(!workspace.path().join("unexpected.txt").exists());
    journal.refresh().unwrap();
    let rows = journal.read_all().unwrap();
    for (tool, status, executed) in [
        ("read", "succeeded", true),
        ("write", "not_executed", false),
    ] {
        let receipts: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.kind() == Some("tool_result")
                    && row.get("tool").and_then(Value::as_str) == Some(tool)
            })
            .collect();
        assert_eq!(
            receipts.len(),
            1,
            "expected one receipt for {tool}: {rows:?}"
        );
        assert_eq!(receipts[0].get("status"), Some(&json!(status)));
        assert_eq!(receipts[0].get("executed"), Some(&json!(executed)));
    }
    let synthesis = timeout(
        DEADLINE,
        daemon.deepthink_set_phase(&session_id, run, "synthesize"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(synthesis["effects_scope"], "write_edit");
    assert!(!daemon.is_deepthink_thinking_locked(&session_id));
    socket.stop().await;
}

#[test]
fn session_scratch_cas_does_not_share_content_across_runs_or_with_the_workspace() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let scratch_root = tempdir().unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config
        .configure_deepthink(true, "D2", Some(scratch_root.path().to_path_buf()))
        .unwrap();
    let root = config.scratch_root().unwrap();
    let forbidden = [workspace.path(), state.path()];
    let limits = ScratchLimits::default();
    let first = SessionScratch::open(root, "run-a", &forbidden, limits).unwrap();
    let second = SessionScratch::open(root, "run-b", &forbidden, limits).unwrap();
    let bytes = b"evidence private to this run";
    let blob = first.put_blob(bytes).unwrap();
    assert_eq!(first.put_blob(bytes).unwrap(), blob);
    assert_eq!(first.get_blob(&blob.sha256).unwrap(), bytes);
    assert!(
        matches!(second.get_blob(&blob.sha256), Err(ScratchError::Io(error)) if error.kind() == ErrorKind::NotFound)
    );
    assert_eq!(
        std::fs::read(root.join("run-a").join(&blob.rel_path)).unwrap(),
        bytes
    );
    assert!(!root.join("run-b").join(&blob.rel_path).exists());
    assert!(matches!(
        SessionScratch::open(workspace.path(), "run-a", &forbidden, limits),
        Err(ScratchError::Containment(_))
    ));
    assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(state.path()).unwrap().count(), 0);
}

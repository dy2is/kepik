#![cfg(unix)]

use std::{io, net::SocketAddr, path::Path, process::Stdio, time::Duration};

use futures_util::{SinkExt, StreamExt};
use kepik_types::{RpcRequest, ServerFrame, WireEvent};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, ChildStderr, Command},
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const MODEL: &str = "gemini-4-neon";
const SESSION: &str = "w108-held-stream";
const PROMPT: &str = "Name a color.";
const PARTIAL: &str = "One color is ";
const DEADLINE: Duration = Duration::from_secs(15);
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[tokio::test]
async fn sigint_during_stream_replays_only_the_interrupted_partial_after_restart() {
    timeout(Duration::from_secs(45), fixture())
        .await
        .expect("active daemon restart fixture deadline");
}

async fn fixture() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("workspace");
    std::fs::create_dir(&cwd).unwrap();
    let provider = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    provider.set_nonblocking(true).unwrap();
    let address = provider.local_addr().unwrap();
    let listener = TcpListener::from_std(provider.try_clone().unwrap()).unwrap();

    let (mut first, mut socket) = DaemonChild::start(root.path(), address).await;
    answer_startup_catalog(&listener).await;
    let (created, _) = rpc(
        &mut socket,
        "new",
        json!({"cwd": cwd, "session_id": SESSION, "model": MODEL}),
    )
    .await;
    assert_eq!(created["session"]["session_id"], SESSION);
    assert_eq!(created["model"], MODEL);
    let (accepted, mut events) = rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": PROMPT}),
    )
    .await;
    assert_eq!(accepted["accepted"], true);
    let held_stream = send_one_delta(&listener).await;
    let turn_id = loop {
        if let Some(delta) = events.iter().find(|event| event.event == "text") {
            assert_eq!(delta.session_id, SESSION);
            assert_eq!(delta.payload["text"], PARTIAL);
            break delta.turn_id.clone().expect("live delta turn ID");
        }
        let ServerFrame::Event { event } = frame(&mut socket).await else {
            panic!("expected a live event while waiting for text");
        };
        assert_ne!(event.event, "turn_end", "turn ended before its delta");
        events.push(event);
    };
    assert!(events.iter().all(|event| event.event != "turn_end"));
    assert_no_tools(&events);

    // Keep the provider body incomplete and the client attached until the
    // owned process has exited. Neither EOF nor client disconnect precedes SIGINT.
    first.interrupt_and_wait().await;
    drop(held_stream);
    drop(socket);

    let (mut second, mut socket) = DaemonChild::start(root.path(), address).await;
    answer_startup_catalog(&listener).await;
    let params = json!({"session_id": SESSION});
    let (snapshot, live) = rpc(&mut socket, "attach", params.clone()).await;
    assert!(
        live.is_empty(),
        "unexpected live frames during attach: {live:?}"
    );
    assert_eq!(snapshot["attached"], true);
    assert_eq!(snapshot["session"]["session_id"], SESSION);
    assert_eq!(snapshot["running"], false);
    assert_eq!(snapshot["recovery_required"], false);
    assert_eq!(snapshot["recovery"]["disposition"], "interrupted");
    assert_eq!(snapshot["queue"], json!([]));
    assert_eq!(snapshot["pending_gates"], json!([]));
    assert_eq!(snapshot["live_tail"], json!([]));
    let attached: Vec<WireEvent> = serde_json::from_value(snapshot["replay"].clone()).unwrap();
    assert_no_tools(&attached);

    let user = one_event(&attached, "user");
    let request = one_event(&attached, "provider_request");
    let cancelled = one_event(&attached, "provider_cancelled");
    let assistant = one_event(&attached, "assistant");
    let terminal = one_event(&attached, "turn_end");
    let mut previous = 0;
    for row in [user, request, cancelled, assistant, terminal] {
        assert_eq!(row.session_id, SESSION);
        assert_eq!(row.turn_id.as_deref(), Some(turn_id.as_str()));
        let n = row.journal_n.expect("durable journal sequence");
        assert!(n > previous, "out-of-order durable row: {row:?}");
        previous = n;
    }
    assert_eq!(user.payload["text"], PROMPT);
    assert!(request.payload["request_id"].is_string());
    assert_eq!(
        cancelled.payload["request_id"],
        request.payload["request_id"]
    );
    assert_eq!(cancelled.payload["stage"], "stream");
    assert_eq!(
        cancelled.payload["outcome"],
        "cancelled_locally_remote_outcome_unknown"
    );
    assert_eq!(assistant.payload["text"], PARTIAL);
    assert_eq!(assistant.payload["partial"], true);
    assert_eq!(assistant.payload["interrupted"], true);
    assert_eq!(terminal.payload["reason"], "interrupted");
    assert_eq!(terminal.payload["status"], "cancelled");
    assert_eq!(terminal.payload["partial"], true);

    // The assistant row above is the durable partial. A spooled delta is
    // not a second transcript event, even if it carries a journal sequence.
    let unexpected = attached
        .iter()
        .filter(|event| {
            matches!(
                event.event.as_str(),
                "text"
                    | "stream_text"
                    | "assistant_committed"
                    | "provider_done"
                    | "provider_response"
            )
        })
        .collect::<Vec<_>>();
    assert!(
        unexpected.is_empty(),
        "attach replay exposed live/delta or completion rows beside the committed interrupted partial: {unexpected:#?}"
    );

    let (replay, replayed) = rpc(&mut socket, "replay", params).await;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["count"], attached.len());
    assert_eq!(replayed.len(), attached.len());
    for (from_attach, from_replay) in attached.iter().zip(replayed) {
        assert_eq!(from_replay.session_id, from_attach.session_id);
        assert_eq!(from_replay.event, from_attach.event);
        assert_eq!(from_replay.journal_n, from_attach.journal_n);
        let mut payload = from_replay.payload;
        assert_eq!(
            payload.as_object_mut().unwrap().remove("replayed"),
            Some(json!(true))
        );
        assert_eq!(payload, from_attach.payload);
    }
    second.interrupt_and_wait().await;

    // Exactly one catalog read per startup and one chat request overall.
    // After both exits, check the listener backlog
    // directly: no quiet-period sleep or async listener scheduling assumption.
    assert!(
        matches!(provider.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock),
        "unexpected additional provider connection"
    );
    assert_eq!(cwd.read_dir().unwrap().count(), 0);
}

struct DaemonChild {
    child: Child,
    stderr: BufReader<ChildStderr>,
    startup: String,
}

impl DaemonChild {
    async fn start(root: &Path, provider: SocketAddr) -> (Self, Socket) {
        // The binary does not report the address selected for bind port 0.
        // Reserve a kernel-chosen port and release it just before spawning.
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let bind = reservation.local_addr().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_kepik-daemon"));
        command
            .current_dir(root)
            .env_clear()
            .env("HOME", root)
            .env("KEPIK_HOME", root.join("state"))
            .env("KEPIK_DAEMON_BIND", bind.to_string())
            .env("KEPIK_EFFECTS", "off")
            .env("KEPIK_READ_ONLY_SLICE", "0")
            .env("KEPIK_EXEC_NET", "isolated")
            .env("KEPIK_PROTOCOL", "openai")
            .env("KEPIK_BASE_URL", format!("http://{provider}"))
            .env("NO_PROXY", "127.0.0.1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        drop(reservation);
        let mut child = command.spawn().expect("spawn owned kepik-daemon");
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut startup = String::new();
        timeout(DEADLINE, async {
            while !startup.contains("kepik-daemon shutdown signal handler: installed")
                || !startup.contains("kepik-daemon effects posture: off")
            {
                assert_ne!(
                    stderr.read_line(&mut startup).await.unwrap(),
                    0,
                    "daemon exited before readiness: {startup}"
                );
            }
        })
        .await
        .unwrap_or_else(|_| panic!("daemon readiness deadline: {startup}"));
        let daemon = Self {
            child,
            stderr,
            startup,
        };
        let mut socket = connect_async(format!("ws://{bind}")).await.unwrap().0;
        let (caps, _) = rpc(&mut socket, "capabilities", json!({})).await;
        assert_eq!(caps["effects_posture"], "off");
        assert_eq!(caps["effectful_tools_enabled"], false);
        assert_eq!(caps["enabled_tools"], json!([]));
        assert_eq!(caps["approval_required_tools"], json!([]));
        assert_eq!(caps["mcp"]["enabled"], false);
        (daemon, socket)
    }

    async fn interrupt_and_wait(&mut self) {
        // An unreaped child owns this PID even if it exits between id() and kill.
        let pid = self.child.id().expect("running daemon PID").to_string();
        let status = timeout(
            DEADLINE,
            Command::new("kill")
                .args(["-INT", &pid])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .kill_on_drop(true)
                .status(),
        )
        .await
        .expect("SIGINT command deadline")
        .expect("send SIGINT to owned daemon");
        assert!(status.success(), "SIGINT command failed: {status}");
        let (status, stderr) = timeout(DEADLINE, async {
            tokio::join!(
                self.child.wait(),
                self.stderr.read_to_string(&mut self.startup)
            )
        })
        .await
        .expect("daemon did not exit within the SIGINT deadline");
        stderr.unwrap();
        assert!(
            status.unwrap().success(),
            "daemon failed to drain: {}",
            self.startup
        );
    }
}

// Complete the daemon's background catalog probe before sending any RPC.
// Each process must issue exactly this GET, with no auth and no request body.
async fn answer_startup_catalog(listener: &TcpListener) {
    let (stream, _) = timeout(DEADLINE, listener.accept())
        .await
        .expect("catalog probe deadline")
        .unwrap();
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(line, "GET /v1/models HTTP/1.1\r\n");
    loop {
        line.clear();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').expect("catalog header");
        assert!(!name.eq_ignore_ascii_case("authorization"));
        assert!(!name.eq_ignore_ascii_case("transfer-encoding"));
        if name.eq_ignore_ascii_case("content-length") {
            assert_eq!(value.trim(), "0");
        }
    }
    let body = json!({"data": [{"id": MODEL}]}).to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
    );
    stream
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
}

async fn send_one_delta(listener: &TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(line, "POST /v1/chat/completions HTTP/1.1\r\n");
    let mut length = None;
    loop {
        line.clear();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            assert!(!name.eq_ignore_ascii_case("authorization"));
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse().unwrap());
            }
        }
    }
    let mut body = vec![0; length.expect("request Content-Length")];
    stream.read_exact(&mut body).await.unwrap();
    let request: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    assert!(request.get("tools").is_none(), "unexpected tool schemas");
    assert!(request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| { message["role"] == "user" && message["content"] == PROMPT }));

    let delta = json!({"choices": [{"index": 0, "delta": {"content": PARTIAL}}]});
    let sse = format!("data: {delta}\n\n");
    let withheld = "data: [DONE]\n\n";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
        sse.len() + withheld.len()
    );
    let mut stream = stream.into_inner();
    stream.write_all(response.as_bytes()).await.unwrap();
    stream
}

fn one_event<'a>(events: &'a [WireEvent], kind: &str) -> &'a WireEvent {
    let mut matches = events.iter().filter(|event| event.event == kind);
    let event = matches.next().unwrap_or_else(|| panic!("missing {kind}"));
    assert!(matches.next().is_none(), "duplicate {kind}");
    event
}

fn assert_no_tools(events: &[WireEvent]) {
    for event in events {
        let kind = event.event.as_str();
        assert!(
            !matches!(kind, "action" | "result" | "ask" | "approve")
                && ![
                    "tool",
                    "effect",
                    "approval",
                    "approve_",
                    "stream_tool",
                    "stream_result"
                ]
                .iter()
                .any(|prefix| kind.starts_with(prefix)),
            "unexpected tool or effect event: {event:?}"
        );
    }
}

async fn rpc(socket: &mut Socket, method: &str, params: Value) -> (Value, Vec<WireEvent>) {
    let request = RpcRequest::new(method, method, params);
    socket
        .send(Message::Text(
            serde_json::to_string(&request).unwrap().into(),
        ))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        match frame(socket).await {
            ServerFrame::Response { response } => {
                assert_eq!(response.req_id, request.req_id);
                assert!(response.error.is_none(), "{method} failed: {response:?}");
                return (response.result.unwrap(), events);
            }
            ServerFrame::Event { event } => events.push(event),
            other => panic!("unexpected frame during {method}: {other:?}"),
        }
    }
}

async fn frame(socket: &mut Socket) -> ServerFrame {
    loop {
        if let Message::Text(text) = socket.next().await.expect("socket open").unwrap() {
            return serde_json::from_str(&text).expect("valid server frame");
        }
    }
}

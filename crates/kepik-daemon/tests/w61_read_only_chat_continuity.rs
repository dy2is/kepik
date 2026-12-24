use std::{future::Future, io, process::Command, time::Duration};

use futures_util::{SinkExt, StreamExt};
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, ServerFrame, WireEvent};
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const MODEL: &str = "gemini-4-neon";
const SESSION: &str = "w61-french-chat";
const DEADLINE: Duration = Duration::from_secs(15);
const PROMPTS: [&str; 2] = [
    "Je prépare un pique-nique pour samedi. Tu me conseilles quoi comme dessert ?",
    "Bonne idée ! Et qu’est-ce que je peux mettre dedans à la place des fraises ?",
];
const REPLIES: [[&str; 2]; 2] = [
    ["Une tarte aux fraises, ", "c’est facile à partager."],
    [
        "Essaie les framboises : ",
        "elles iront très bien dans la tarte.",
    ],
];

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[test]
fn french_plain_chat_keeps_both_turns_without_tools() {
    run_isolated(
        "french_plain_chat_keeps_both_turns_without_tools",
        run_chat_fixture(),
    );
}

#[test]
fn french_plain_chat_keeps_ab_session_context_isolated() {
    run_isolated(
        "french_plain_chat_keeps_ab_session_context_isolated",
        run_session_isolation_fixture(),
    );
}

fn run_isolated(test: &str, fixture: impl Future<Output = ()>) {
    const CHILD: &str = "KEPIK_W61_ISOLATED_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        // The production daemon and HTTP client honor ambient provider and
        // proxy settings. Isolate them without changing the parent test environment.
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env_clear()
            .env(CHILD, "1")
            .env("KEPIK_PROTOCOL", "openai")
            .env("NO_PROXY", "127.0.0.1")
            .output()
            .expect("run the isolated fixture");
        assert!(
            output.status.success(),
            "isolated fixture failed ({}):\n{}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(DEADLINE, fixture)
                .await
                .expect("French plain-chat fixture deadline");
        });
}

struct ChatFixture {
    _state: TempDir,
    cwd: TempDir,
    url: String,
    stop: oneshot::Sender<()>,
    server: JoinHandle<io::Result<()>>,
    provider: JoinHandle<Vec<Value>>,
}

impl ChatFixture {
    async fn start<const N: usize>(replies: [[&'static str; 2]; N]) -> (Self, Socket) {
        let state = tempdir().unwrap();
        let cwd = tempdir().unwrap();
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.provider_base_url = format!("http://{}", provider.local_addr().unwrap());
        let provider = tokio::spawn(serve_completions(provider, replies));
        let daemon = Daemon::new(config).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(daemon.serve_listener_until(
            listener,
            async { stopped.await.unwrap() },
            DEADLINE,
        ));

        let mut socket = connect_async(&url).await.unwrap().0;
        let (capabilities, _) = rpc(&mut socket, "capabilities", json!({})).await;
        assert_eq!(capabilities["effects_posture"], "off");
        assert_eq!(capabilities["effectful_tools_enabled"], false);
        assert_eq!(capabilities["enabled_tools"], json!([]));
        assert_eq!(capabilities["approval_required_tools"], json!([]));
        (
            Self {
                _state: state,
                cwd,
                url,
                stop,
                server,
                provider,
            },
            socket,
        )
    }

    async fn finish(self, mut socket: Socket) -> Vec<Value> {
        let requests = self.provider.await.unwrap();
        for request in &requests {
            assert_eq!(request["model"], MODEL);
            assert_eq!(request["stream"], true);
            assert!(
                request.get("tools").is_none(),
                "effects-off requests must omit tool schemas: {request}"
            );
        }
        assert_eq!(self.cwd.path().read_dir().unwrap().count(), 0);
        socket.close(None).await.unwrap();
        self.stop.send(()).unwrap();
        self.server.await.unwrap().unwrap();
        requests
    }
}

async fn run_chat_fixture() {
    let (fixture, mut socket) = ChatFixture::start(REPLIES).await;
    let (created, _) = rpc(
        &mut socket,
        "new",
        json!({"cwd": fixture.cwd.path(), "session_id": SESSION, "model": MODEL}),
    )
    .await;
    assert_eq!(created["model"], MODEL);

    let mut turn_ids = Vec::new();
    for (prompt, chunks) in PROMPTS.into_iter().zip(REPLIES) {
        turn_ids.push(chat_turn(&mut socket, SESSION, prompt, chunks).await);
    }
    assert_ne!(turn_ids[0], turn_ids[1]);
    socket.close(None).await.unwrap();

    let mut reattached = connect_async(&fixture.url).await.unwrap().0;
    let (snapshot, live_events) =
        rpc(&mut reattached, "attach", json!({"session_id": SESSION})).await;
    assert!(live_events.is_empty(), "{live_events:?}");
    assert_eq!(snapshot["attached"], true);
    assert_eq!(snapshot["model"], MODEL);
    assert_eq!(snapshot["recovery_required"], false);
    assert_eq!(snapshot["pending_gates"], json!([]));
    assert_eq!(snapshot["live_tail"], json!([]));
    let attached_rows: Vec<WireEvent> = serde_json::from_value(snapshot["replay"].clone()).unwrap();
    assert_transcript(&attached_rows, &turn_ids);

    let (replay, replayed_rows) =
        rpc(&mut reattached, "replay", json!({"session_id": SESSION})).await;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["count"], replayed_rows.len());
    for row in &replayed_rows {
        // Spool frames carry an explicit payload. Their top-level replay
        // marker is decoded as extra metadata; flat journal rows have it
        // alongside their other payload fields.
        assert_eq!(
            row.extra
                .get("replayed")
                .or_else(|| row.payload.get("replayed")),
            Some(&Value::Bool(true)),
            "missing replay marker: {row:?}"
        );
    }
    assert_transcript(&replayed_rows, &turn_ids);

    let requests = fixture.finish(reattached).await;
    let first_reply = REPLIES[0].concat();
    let expected = [
        ("user", PROMPTS[0]),
        ("assistant", first_reply.as_str()),
        ("user", PROMPTS[1]),
    ];
    assert_eq!(conversation(&requests[0]), expected[..1]);
    assert_eq!(conversation(&requests[1]), expected);
}

async fn run_session_isolation_fixture() {
    const SESSIONS: [(&str, &str); 2] = [("A", "w72-french-a"), ("B", "w72-french-b")];
    const ISOLATION_REPLIES: [[&str; 2]; 4] = [
        ["C’est noté : ", "casier 26."],
        ["Je retiens : ", "casier 83."],
        ["Ton casier porte ", "le numéro 26."],
        ["Ton casier porte ", "le numéro 83."],
    ];
    let cases: Value = serde_json::from_str(include_str!(
        "../../../bench/fixtures/kepik-french-chat.json"
    ))
    .unwrap();
    let turns: [Value; 4] = serde_json::from_value(cases["session-isolation"].clone()).unwrap();
    let prompts = turns
        .each_ref()
        .map(|turn| turn["prompt"].as_str().expect("fixture prompt"));

    let (fixture, mut socket) = ChatFixture::start(ISOLATION_REPLIES).await;
    for (i, (prompt, chunks)) in prompts.into_iter().zip(ISOLATION_REPLIES).enumerate() {
        let (letter, session_id) = SESSIONS[i % 2];
        assert_eq!(turns[i]["session"], letter);
        if i > 0 {
            let (_, previous_id) = SESSIONS[(i - 1) % 2];
            let (detached, events) =
                rpc(&mut socket, "detach", json!({"session_id": previous_id})).await;
            assert_eq!(detached["detached"], true);
            assert_no_effects(&events);
        }
        let (active, events) = if i < 2 {
            rpc(
                &mut socket,
                "new",
                json!({"cwd": fixture.cwd.path(), "session_id": session_id, "model": MODEL}),
            )
            .await
        } else {
            rpc(&mut socket, "attach", json!({"session_id": session_id})).await
        };
        assert_no_effects(&events);
        assert_eq!(active["attached"], true);
        assert_eq!(active["session"]["session_id"], session_id);
        assert_eq!(active["model"], MODEL);
        chat_turn(&mut socket, session_id, prompt, chunks).await;
    }

    // The replies are canned; the actual evidence is the request history.
    let requests = fixture.finish(socket).await;
    assert_eq!(requests.len(), turns.len());
    for i in 0..2 {
        let initial_reply = ISOLATION_REPLIES[i].concat();
        let expected = [
            ("user", prompts[i]),
            ("assistant", initial_reply.as_str()),
            ("user", prompts[i + 2]),
        ];
        assert_eq!(conversation(&requests[i]), expected[..1]);
        assert_eq!(conversation(&requests[i + 2]), expected);
        // Also check for verbatim leakage via system or developer messages,
        // which conversation() intentionally omits.
        let foreign = 1 - i;
        let foreign_seed_reply = ISOLATION_REPLIES[foreign].concat();
        let foreign_followup_reply = ISOLATION_REPLIES[foreign + 2].concat();
        for request in [&requests[i], &requests[i + 2]] {
            let messages = request["messages"].to_string();
            for text in [
                prompts[foreign],
                foreign_seed_reply.as_str(),
                foreign_followup_reply.as_str(),
            ] {
                assert!(!messages.contains(text), "{messages}");
            }
        }
    }
}

async fn chat_turn(
    socket: &mut Socket,
    session_id: &str,
    prompt: &str,
    chunks: [&str; 2],
) -> String {
    let (accepted, mut events) = rpc(
        socket,
        "chat",
        json!({"session_id": session_id, "text": prompt}),
    )
    .await;
    assert_eq!(accepted["accepted"], true);
    while !events.iter().any(|event| event.event == "turn_end") {
        match frame(socket).await {
            ServerFrame::Event { event } => events.push(event),
            other => panic!("expected a live chat event, got {other:?}"),
        }
    }
    let terminal = events.last().unwrap();
    assert_eq!(terminal.event, "turn_end");
    assert_eq!(terminal.payload["reason"], "done", "{events:?}");
    assert_eq!(terminal.payload["status"], "done");
    let turn_id = terminal.turn_id.as_deref().expect("terminal turn ID");
    let chat = events
        .iter()
        .filter(|event| {
            matches!(
                event.event.as_str(),
                "user" | "text" | "assistant_committed" | "turn_end"
            )
        })
        .map(|event| {
            assert_eq!(event.session_id, session_id);
            assert_eq!(event.turn_id.as_deref(), Some(turn_id));
            (
                event.event.as_str(),
                event.payload["text"].as_str().unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    assert_no_effects(&events);
    let reply = chunks.concat();
    assert_eq!(
        chat,
        [
            ("user", prompt),
            ("text", chunks[0]),
            ("text", chunks[1]),
            ("assistant_committed", reply.as_str()),
            ("turn_end", ""),
        ]
    );
    turn_id.to_owned()
}

fn conversation(request: &Value) -> Vec<(&str, &str)> {
    request["messages"]
        .as_array()
        .expect("chat-completions messages")
        .iter()
        .filter_map(|message| {
            let role = message["role"].as_str().unwrap();
            assert!(message.get("tool_calls").is_none(), "{message}");
            assert!(message.get("tool_call_id").is_none(), "{message}");
            (!matches!(role, "system" | "developer"))
                .then(|| (role, message["content"].as_str().unwrap()))
        })
        .collect()
}

fn assert_transcript(rows: &[WireEvent], turn_ids: &[String]) {
    assert_no_effects(rows);
    let actual = rows
        .iter()
        .filter_map(|row| {
            let value = match row.event.as_str() {
                "user" | "assistant" => row.payload["text"].as_str().unwrap(),
                "turn_end" => row.payload["reason"].as_str().unwrap(),
                _ => return None,
            };
            assert_eq!(row.session_id, SESSION);
            Some((row.turn_id.as_deref().unwrap(), row.event.as_str(), value))
        })
        .collect::<Vec<_>>();
    let first = turn_ids[0].as_str();
    let second = turn_ids[1].as_str();
    assert_eq!(
        actual,
        [
            (first, "user", PROMPTS[0]),
            (first, "assistant", REPLIES[0].concat().as_str()),
            (first, "turn_end", "done"),
            (second, "user", PROMPTS[1]),
            (second, "assistant", REPLIES[1].concat().as_str()),
            (second, "turn_end", "done"),
        ]
    );
}

fn assert_no_effects(events: &[WireEvent]) {
    for event in events {
        let kind = event.event.as_str();
        assert!(
            !matches!(kind, "error" | "action" | "result" | "ask" | "approve")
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
            "unexpected event in effects-off plain chat: {event:?}"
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

async fn serve_completions<const N: usize>(
    listener: TcpListener,
    replies: [[&str; 2]; N],
) -> Vec<Value> {
    let mut requests = Vec::new();
    for chunks in replies {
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
        requests.push(serde_json::from_slice(&body).unwrap());

        let mut sse = String::new();
        for chunk in chunks {
            let delta = json!({"choices": [{"index": 0, "delta": {"content": chunk}}]});
            sse.push_str(&format!("data: {delta}\n\n"));
        }
        sse.push_str("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
            sse.len()
        );
        stream
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    }
    requests
}

//! Recovery after effect start but before a terminal receipt. Only the crash
//! prefix is fabricated; attach, recovery, and the next turn use the daemon.

use std::{
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use kepik_core::{journal::Journal, tools::ReceiptLedger, ToolCallEnvelope};
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, RpcResponse, ServerFrame, WireEvent};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const SESSION: &str = "w125-recovery";
const OLD_TURN: &str = "crashed-turn";
const OLD_REQUEST: &str = "finished-before-crash";
const CALL: &str = "interrupted-write";
const APPROVAL: &str = "approved-before-crash";
const MODEL: &str = "fixture-model";
const PROMPT: &str = "Reply with a greeting only; do not change anything.";
const REPLY: &str = "Hello!";
const DEADLINE: Duration = Duration::from_secs(15);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[test]
fn approved_write_without_receipt_is_not_replayed_after_recovery() {
    const CHILD: &str = "KEPIK_W125_ISOLATED_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        // Isolate settings, provider routing, and HTTP proxy variables as in W61.
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "approved_write_without_receipt_is_not_replayed_after_recovery",
            ])
            .env_clear()
            .env(CHILD, "1")
            .env("KEPIK_PROTOCOL", "openai")
            .env("NO_PROXY", "127.0.0.1")
            .output()
            .unwrap();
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
        .block_on(async { timeout(DEADLINE, fixture()).await.expect("W125 deadline") });
}

async fn fixture() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let prefix = {
        let mut journal =
            Journal::create_session(state.path(), SESSION, workspace.path(), None, MODEL).unwrap();
        let call = ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: CALL.into(),
            session_id: SESSION.into(),
            tool: "write".into(),
            arguments: json!({"path":"never-write.txt","content":"fixture only"}),
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: Default::default(),
        };
        for (kind, fields) in [
            ("turn_start", json!({"model":MODEL})),
            ("user", json!({"text":"Write a sample file."})),
            ("provider_request", json!({"request_id":OLD_REQUEST})),
            ("provider_done", json!({"request_id":OLD_REQUEST})),
            (
                "assistant",
                json!({"request_id":OLD_REQUEST,"tool_calls":[
                    {"id":CALL,"name":"write","arguments":call.arguments}
                ]}),
            ),
            (
                "approve_request",
                json!({
                    "approval_id":APPROVAL,"call_id":CALL,"session_id":SESSION,"gate_kind":"approval",
                    "description":"Approve a sample write","family":"write","fingerprint":call.fingerprint()
                }),
            ),
            (
                "approve_response",
                json!({
                    "approval_id":APPROVAL,"call_id":CALL,"session_id":SESSION,
                    "family":"write","fingerprint":call.fingerprint(),"decision":"allow"
                }),
            ),
        ] {
            let mut fields = fields;
            fields["turn_id"] = json!(OLD_TURN);
            journal.emit(kind, fields).unwrap();
        }
        let journal = Arc::new(Mutex::new(journal));
        let ledger = ReceiptLedger::new(journal.clone());
        let action = ledger.action(&call, "allow_after_approval").unwrap();
        ledger.effect_started(&call, &action).unwrap();
        // The marker only describes the crash window: do not execute the call.
        // No result, turn terminal, or operator acknowledgement has been written.
        let rows = journal.lock().unwrap().read_all().unwrap();
        rows.iter().map(|row| row.to_value()).collect::<Vec<_>>()
    };
    let action_n = prefix[prefix.len() - 2]["n"].as_u64().unwrap();

    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config.provider_base_url = format!("http://{}", provider.local_addr().unwrap());
    let daemon = Daemon::new(config).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (stop, stopped) = oneshot::channel();
    let server = tokio::spawn(daemon.serve_listener_until(
        listener,
        async { stopped.await.unwrap() },
        DEADLINE,
    ));
    let mut socket = connect_async(url).await.unwrap().0;
    let caps = rpc(&mut socket, "capabilities", json!({}))
        .await
        .0
        .result
        .unwrap();
    assert_eq!(caps["effects_posture"], "off");
    assert_eq!(caps["enabled_tools"], json!([]));

    let before = session_rpc(&mut socket, "attach").await;
    assert_eq!(before["recovery_required"], true);
    assert_eq!(
        before["pending_gates"],
        json!([]),
        "do not re-open the approved gate"
    );
    assert_eq!(before["recovery"]["disposition"], "uncertain");
    assert_eq!(before["recovery"]["pending_call_ids"], json!([CALL]));
    assert_eq!(before["recovery"]["completed_call_ids"], json!([]));
    let effects = before["recovery"]["in_flight_effects"].as_array().unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0]["call_id"], CALL);
    assert_eq!(effects[0]["action_n"], action_n);
    assert_eq!(effects[0]["disposition"], "uncertain");
    assert!(effects[0]["result_n"].is_null());
    assert!(effects[0]["receipt_status"].is_null());
    assert_no_outcome_frames(&before);

    let (refused, events) = rpc(
        &mut socket,
        "chat",
        json!({"session_id":SESSION,"text":PROMPT}),
    )
    .await;
    let error = refused
        .error
        .expect("chat must be blocked before acknowledgement");
    assert_eq!(error.code, "chat");
    assert!(error.message.contains("explicit recovery"), "{error:?}");
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(
        session_rpc(&mut socket, "history").await["events"],
        json!(prefix)
    );

    // B2: silence is refused while an in-doubt write exists. The refusal names
    // the call and the three accepted values, and writes nothing.
    let (silent, events) = rpc(&mut socket, "recover", json!({"session_id": SESSION})).await;
    let error = silent
        .error
        .expect("an undecided in-doubt write must block acknowledgement");
    assert!(error.message.contains(CALL), "{error:?}");
    assert!(
        error.message.contains("applied | not_applied | unknown"),
        "{error:?}"
    );
    assert!(events.is_empty(), "{events:?}");
    let refused_rows = Journal::open_existing(state.path(), SESSION)
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(
        refused_rows.len(),
        prefix.len(),
        "a refused acknowledgement writes no row"
    );

    let ack = rpc(
        &mut socket,
        "recover",
        json!({"session_id": SESSION, "settlements": {CALL: "not_applied"}}),
    )
    .await
    .0
    .result
    .unwrap();
    assert_eq!(ack["acknowledged"], true);
    assert_eq!(ack["closed_open_turn"], true);
    assert_eq!(ack["recovery_required"], false);
    let acknowledged = session_rpc(&mut socket, "attach").await;
    assert_eq!(acknowledged["recovery_required"], false);
    assert_eq!(acknowledged["recovery"]["disposition"], "interrupted");
    assert_eq!(
        acknowledged["recovery"]["completed_call_ids"],
        json!([CALL]),
        "the operator decision settles the call with one linked terminal row"
    );
    assert_no_outcome_frames(&acknowledged);
    assert_eq!(
        session_rpc(&mut socket, "recover").await["acknowledged"],
        false
    );

    // Start the responder only now. Any earlier or duplicate request either
    // steals this fixture response or shows up in the durable request count.
    let provider = tokio::spawn(serve_greeting(provider));
    let (accepted, mut events) = rpc(
        &mut socket,
        "chat",
        json!({"session_id":SESSION,"text":PROMPT}),
    )
    .await;
    assert_eq!(
        accepted.result.expect("benign chat accepted")["accepted"],
        true
    );
    while !events.iter().any(|event| event.event == "turn_end") {
        let ServerFrame::Event { event } = frame(&mut socket).await else {
            panic!("expected a live chat event");
        };
        events.push(event);
    }
    let terminal = events.last().unwrap();
    assert_eq!(terminal.event, "turn_end");
    assert_eq!(terminal.payload["reason"], "done", "{events:?}");
    let new_turn = terminal.turn_id.as_deref().expect("new turn ID");
    assert_ne!(new_turn, OLD_TURN);
    assert!(events
        .iter()
        .any(|event| event.event == "assistant_committed" && event.payload["text"] == REPLY));
    assert_no_delivery(&events);
    assert!(events.iter().all(|event| !matches!(
        event.event.as_str(),
        "action" | "effect_started" | "approve_request"
    )));

    let request = provider.await.unwrap();
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    assert!(request.get("tools").is_none());
    // The old call is conversation context, not a new request to execute it.
    // The uncertainty is model-only and must appear exactly once before the
    // new user prompt; never persist a fabricated tool_result.
    let conversation = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| !matches!(message["role"].as_str(), Some("system" | "developer")))
        .collect::<Vec<_>>();
    assert_eq!(conversation.len(), 4, "{conversation:?}");
    assert_eq!(conversation[0]["content"], "Write a sample file.");
    assert_eq!(conversation[1]["tool_calls"][0]["id"], CALL);
    assert_eq!(conversation[2]["role"], "tool");
    assert_eq!(conversation[2]["tool_call_id"], CALL);
    assert_eq!(
        conversation[2]["content"],
        "operator attested by inspection that this write/edit was not applied; \
         a retry is safe"
    );
    assert_eq!(conversation[3]["role"], "user");
    assert_eq!(conversation[3]["content"], PROMPT);

    let after = session_rpc(&mut socket, "attach").await;
    assert_eq!(after["recovery_required"], false);
    assert_no_outcome_frames(&after);
    let history = session_rpc(&mut socket, "history").await;
    let rows = history["events"].as_array().unwrap();
    assert_eq!(
        &rows[..prefix.len()],
        prefix.as_slice(),
        "raw crash evidence changed"
    );
    let appended = &rows[prefix.len()..];
    for kind in [
        "action",
        "effect_started",
        "stream_result",
        "retry",
        "approve_request",
        "approve_response",
    ] {
        assert!(
            !appended.iter().any(|row| row["kind"] == kind),
            "unexpected {kind}: {appended:?}"
        );
    }
    // The one terminal row recovery may append is the operator's attestation.
    let settlements: Vec<_> = appended
        .iter()
        .filter(|row| row["kind"] == "tool_result")
        .collect();
    assert_eq!(
        settlements.len(),
        1,
        "exactly one operator settlement row: {appended:?}"
    );
    assert_eq!(settlements[0]["call_id"], CALL);
    assert_eq!(settlements[0]["settled_by"], "operator");
    assert_eq!(settlements[0]["status"], "rejected");
    assert_eq!(settlements[0]["executed"], false);
    assert_eq!(settlements[0]["action_id"], json!(format!("ev:{action_n}")));
    let rows_of = |kind: &str| {
        appended
            .iter()
            .filter(|row| row["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let acknowledgements = rows_of("recovery_acknowledged");
    let terminals = rows_of("turn_end");
    let requests = rows_of("provider_request");
    assert_eq!(acknowledgements.len(), 1);
    assert_eq!(terminals.len(), 2);
    assert_eq!(terminals[0]["turn_id"], OLD_TURN);
    assert_eq!(terminals[0]["reason"], "interrupted");
    assert_eq!(acknowledgements[0]["prior_disposition"], "uncertain");
    assert_eq!(acknowledgements[0]["through_n"], terminals[0]["n"]);
    assert_eq!(acknowledgements[0]["through_n"], ack["through_n"]);
    assert_eq!(acknowledgements[0]["in_flight_effects"][0]["call_id"], CALL);
    assert_eq!(
        acknowledgements[0]["in_flight_effects"][0]["decision"],
        "not_applied"
    );
    assert_eq!(terminals[1]["turn_id"], new_turn);
    assert_eq!(terminals[1]["reason"], "done");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["turn_id"], new_turn);
    assert_ne!(requests[0]["request_id"], OLD_REQUEST);
    assert_eq!(workspace.path().read_dir().unwrap().count(), 0);

    socket.close(None).await.unwrap();
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

fn assert_no_outcome_frames(snapshot: &Value) {
    for field in ["replay", "live_tail"] {
        let frames: Vec<WireEvent> = serde_json::from_value(snapshot[field].clone()).unwrap();
        assert_no_delivery(&frames);
    }
}

fn assert_no_delivery(frames: &[WireEvent]) {
    assert!(
        frames.iter().all(|frame| {
            // The only result recovery may surface is the operator's own
            // attestation; it is never an observed outcome or a diff.
            let attested =
                frame.payload.get("settled_by").and_then(Value::as_str) == Some("operator");
            (!matches!(
                frame.event.as_str(),
                "tool_result" | "result" | "stream_result"
            ) || attested)
                && frame.payload.get("diff").is_none()
                && frame.payload["meta"].get("diff").is_none()
        }),
        "recovery must not fabricate a delivered result or diff: {frames:?}"
    );
}

async fn session_rpc(socket: &mut Socket, method: &str) -> Value {
    let (response, events) = rpc(socket, method, json!({"session_id":SESSION})).await;
    assert_no_delivery(&events);
    response
        .result
        .unwrap_or_else(|| panic!("{method}: {:?}", response.error))
}

async fn rpc(socket: &mut Socket, method: &str, params: Value) -> (RpcResponse, Vec<WireEvent>) {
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
                return (response, events);
            }
            ServerFrame::Event { event } => events.push(event),
            other => panic!("unexpected frame during {method}: {other:?}"),
        }
    }
}

async fn frame(socket: &mut Socket) -> ServerFrame {
    loop {
        if let Message::Text(text) = socket.next().await.expect("socket open").unwrap() {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn serve_greeting(listener: TcpListener) -> Value {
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
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let mut body = vec![0; length.expect("request Content-Length")];
    stream.read_exact(&mut body).await.unwrap();
    let delta = json!({"choices":[{"index":0,"delta":{"content":REPLY}}]});
    let sse = format!(
        "data: {delta}\n\ndata: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
        sse.len()
    );
    stream
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

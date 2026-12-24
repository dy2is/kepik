//! Command and loopback WebSocket coverage for the swarm client boundary.

use futures_util::{SinkExt, StreamExt};
use kepik_tui::commands::{
    is_reasoning_command, is_swarm_command, palette_visible_names, steer_agent_command,
    SteerAgentCommand, STEER_AGENT_USAGE,
};
use kepik_tui::daemon_client::{ClientFrame, DaemonClient};
use kepik_types::{
    RpcError, ServerFrame, SteeringSeam, SubagentSpawnEvent, SubagentSteerAction,
    SubagentSteerEvent, SwarmBudget, TerritoryAccessMode, TerritoryLease, WireEvent,
    SUBAGENT_VNEXT_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::{io, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

const DEADLINE: Duration = Duration::from_secs(5);

#[test]
fn inspector_commands_take_no_arguments() {
    for (name, parse) in [
        ("/swarm", is_swarm_command as fn(&str) -> bool),
        ("/reasoning", is_reasoning_command),
    ] {
        assert!(parse(name));
        for suffix in [" now", " \t", "-extra"] {
            assert!(!parse(&format!("{name}{suffix}")));
        }
    }
}

#[test]
fn steering_preserves_the_message_and_rejects_missing_arguments() {
    assert_eq!(
        steer_agent_command("/steer-agent\tchild-1   check   the index  "),
        SteerAgentCommand::Steer {
            subagent_id: "child-1".into(),
            message: "check   the index".into(),
        }
    );
    for input in [
        "/steer-agent",
        "/steer-agent \t\u{2003}",
        "/steer-agent child-1",
        "/steer-agent child-1 \t\u{2003}",
    ] {
        assert_eq!(
            steer_agent_command(input),
            SteerAgentCommand::Usage,
            "{input:?}"
        );
    }
    assert_eq!(
        STEER_AGENT_USAGE,
        "usage: /steer-agent <subagent_id> <message>"
    );
    assert_eq!(
        steer_agent_command("/steer-agent-extra child-1 check"),
        SteerAgentCommand::NotCommand
    );
}

#[test]
fn palette_finds_the_new_commands_in_ranked_order() {
    let all = palette_visible_names("");
    for (query, command) in [
        ("swa", "/swarm"),
        ("reaSOn", "/reasoning"),
        ("steer", "/steer-agent"),
    ] {
        assert!(all.contains(&command));
        let ranked = palette_visible_names(query);
        assert_eq!(ranked.first(), Some(&command));
        assert_eq!(palette_visible_names(&query.to_ascii_uppercase()), ranked);
    }
    assert!(palette_visible_names("zzzz-no-match").is_empty());
    assert!(palette_visible_names("steer-agent child-1").is_empty());
}

fn spawn_payload() -> SubagentSpawnEvent {
    SubagentSpawnEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "session-1".into(),
        handle: "child-1".into(),
        parent_handle: None,
        task: "Inspect the fixture index".into(),
        objective: None,
        deliverable: None,
        model: "fixture-model".into(),
        depth: 1,
        lease: TerritoryLease::new("child-1", "fixtures", TerritoryAccessMode::ReadOnly, 1),
        budget: SwarmBudget::default(),
        started_at: None,
        extra: Default::default(),
    }
}

fn steer_payload(seam: Option<SteeringSeam>) -> SubagentSteerEvent {
    SubagentSteerEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "session-1".into(),
        handle: "child-1".into(),
        steering_id: "steer-1".into(),
        action: SubagentSteerAction::Queue,
        seam,
        instruction: Some("Check the fixture index".into()),
        journal_seq: None,
        extra: Default::default(),
    }
}

type Socket = WebSocketStream<TcpStream>;

async fn receive(socket: &mut Socket) -> Value {
    let message = timeout(DEADLINE, socket.next())
        .await
        .expect("request deadline")
        .expect("connection open")
        .expect("valid WebSocket message");
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn send(socket: &mut Socket, frame: Value) {
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn awaited_helpers_correlate_success_and_preserve_typed_errors_and_events() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut socket = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let spawn = receive(&mut socket).await;
        assert_eq!(spawn["req_id"], 1);
        assert_eq!(spawn["method"], "subagent_spawn");
        assert_eq!(spawn["session_id"], "session-1");
        assert_eq!(spawn["lease"]["access_mode"], "read_only");
        assert!(spawn.get("params").is_none());
        assert_eq!(
            serde_json::from_value::<SubagentSpawnEvent>(spawn)
                .unwrap()
                .handle,
            "child-1"
        );
        send(&mut socket, json!({"req_id":"1", "result":{"wrong":true}})).await;
        send(&mut socket, json!({"id":1, "result":{"accepted":true}})).await;

        assert_eq!(
            receive(&mut socket).await,
            json!({
                "req_id": 2, "method": "subagent_steer", "schema_version": 1,
                "session_id": "session-1", "handle": "child-1", "steering_id": "steer-1",
                "action": "queue", "seam": "seam_c", "instruction": "Check the fixture index"
            })
        );
        let event = WireEvent::live("session-1", 7, "subagent_progress", json!({"step_n":3}));
        send(&mut socket, serde_json::to_value(event).unwrap()).await;
        send(
            &mut socket,
            json!({"req_id":2, "error":{
                "code":"read_only_slice", "message":"Swarm is disabled in read-only mode",
                "data":{"method":"subagent_steer"}
            }}),
        )
        .await;
    });

    let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
    let spawn = timeout(DEADLINE, client.spawn_subagent(&spawn_payload()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(spawn.result, Some(json!({"accepted":true})));
    assert!(spawn.error.is_none());
    let steer = timeout(
        DEADLINE,
        client.steer_subagent(&steer_payload(Some(SteeringSeam::SeamC))),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(steer.req_id, Some(json!(2)));
    assert!(steer.result.is_none());
    assert_eq!(
        steer.error,
        Some(RpcError {
            code: "read_only_slice".into(),
            message: "Swarm is disabled in read-only mode".into(),
            data: Some(json!({"method":"subagent_steer"})),
        })
    );
    let frames = client.poll_frames();
    assert!(matches!(&frames[0], ClientFrame::Server(frame)
        if matches!(frame.as_ref(), ServerFrame::Response { response }
            if response.req_id == Some(json!("1")))));
    assert!(matches!(&frames[1], ClientFrame::Server(frame)
        if matches!(frame.as_ref(), ServerFrame::Event { event }
            if event.event == "subagent_progress" && event.event_n == Some(7))));
    timeout(DEADLINE, server).await.unwrap().unwrap();
}

#[tokio::test]
async fn queued_helpers_return_ids_before_replies_and_reject_reserved_fields() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (release, released) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut socket = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let spawn = receive(&mut socket).await;
        let steer = receive(&mut socket).await;
        assert_eq!(spawn["method"], "subagent_spawn");
        assert_eq!(spawn["req_id"], 1);
        assert_eq!(steer["method"], "subagent_steer");
        assert_eq!(steer["req_id"], 2);
        assert!(steer.get("seam").is_none());
        released.await.unwrap();
        send(&mut socket, json!({"req_id":2,"result":{"queued_len":1}})).await;
        send(
            &mut socket,
            json!({"req_id":1,"error":{
                "code":"subagent_spawn","message":"Handle is already active"
            }}),
        )
        .await;
    });

    let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
    let mut invalid = spawn_payload();
    invalid.extra.insert("req_id".into(), json!(99));
    assert_eq!(
        client.send_spawn_subagent(&invalid).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let mut shadowed = steer_payload(None);
    shadowed.extra.insert("handle".into(), json!("wrong-child"));
    assert_eq!(
        client.send_steer_subagent(&shadowed).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let spawn_id = client.send_spawn_subagent(&spawn_payload()).unwrap();
    let steer_id = client.send_steer_subagent(&steer_payload(None)).unwrap();
    assert_ne!(spawn_id, steer_id);
    assert!(client.poll_frames().is_empty());
    release.send(()).unwrap();

    let replies = timeout(DEADLINE, async {
        let mut replies = Vec::new();
        while replies.len() < 2 {
            for frame in client.poll_frames() {
                if let ClientFrame::Server(frame) = frame {
                    if let ServerFrame::Response { response } = *frame {
                        replies.push(response);
                    }
                }
            }
            tokio::task::yield_now().await;
        }
        replies
    })
    .await
    .unwrap();
    assert_eq!(replies[0].req_id.as_ref(), Some(&steer_id));
    assert_eq!(replies[0].result, Some(json!({"queued_len":1})));
    assert_eq!(replies[1].req_id.as_ref(), Some(&spawn_id));
    assert_eq!(replies[1].error.as_ref().unwrap().code, "subagent_spawn");
    timeout(DEADLINE, server).await.unwrap().unwrap();
}

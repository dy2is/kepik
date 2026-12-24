//! End-to-end command dispatch for the Swarm and Reasoning inspector routes.

use futures_util::{SinkExt, StreamExt};
use kepik_tui::{
    app::{
        acknowledge_steer_request, build_steer_event, dispatch_steer_agent,
        dispatch_swarm_inspector, expire_steer_request, swarm_command_action, PendingSteer,
        SwarmCommandAction, SwarmInspectorDispatch, STEER_ACK_DEADLINE,
    },
    capability::GlyphTier,
    commands::{palette_visible_names, STEER_AGENT_USAGE},
    daemon_client::DaemonClient,
    state::ViewState,
    theme::Theme,
};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

const DEADLINE: Duration = Duration::from_secs(5);
type Socket = WebSocketStream<TcpStream>;

async fn receive(socket: &mut Socket) -> Value {
    let frame = timeout(DEADLINE, socket.next())
        .await
        .expect("request deadline")
        .expect("socket stays open")
        .expect("valid WebSocket message");
    serde_json::from_str(frame.to_text().expect("text request")).expect("valid RPC JSON")
}

#[tokio::test]
async fn swarm_and_reasoning_commands_select_their_inspector_tabs() {
    let mut view = ViewState::new(80, 24);
    assert_eq!(
        dispatch_swarm_inspector(&mut view, "/swarm", false),
        SwarmInspectorDispatch::OpenedSwarm
    );
    let swarm = view.render_swarm_inspector_lines(80, 12, GlyphTier::Ascii, &Theme::load());
    assert!(swarm.iter().any(|row| row.contains("Swarm")), "{swarm:?}");
    assert!(
        !swarm.iter().any(|row| row.contains("Reasoning")),
        "the Swarm tab must not be the Reasoning view: {swarm:?}"
    );

    assert_eq!(
        dispatch_swarm_inspector(&mut view, "/reasoning", false),
        SwarmInspectorDispatch::OpenedReasoning
    );
    let reasoning = view.render_reasoning_inspector_lines(80, 12, GlyphTier::Ascii, &Theme::load());
    assert!(
        reasoning.iter().any(|row| row.contains("Reasoning")),
        "{reasoning:?}"
    );

    assert_eq!(
        dispatch_swarm_inspector(&mut view, "/swarm", true),
        SwarmInspectorDispatch::BlockedByPendingGate
    );
    assert_eq!(
        dispatch_swarm_inspector(&mut view, "/other", false),
        SwarmInspectorDispatch::NotCommand
    );
}

#[test]
fn command_classifier_and_palette_keep_exact_boundaries_and_order() {
    assert_eq!(
        swarm_command_action("/swarm"),
        SwarmCommandAction::OpenSwarm
    );
    assert_eq!(
        swarm_command_action("/reasoning"),
        SwarmCommandAction::OpenReasoning
    );
    assert_eq!(
        swarm_command_action("/swarm now"),
        SwarmCommandAction::NotCommand
    );
    assert_eq!(
        swarm_command_action("/reasoning now"),
        SwarmCommandAction::NotCommand
    );
    for invalid in [
        "/steer-agent",
        "/steer-agent child-1",
        "/steer-agent child-1  \t",
    ] {
        assert_eq!(
            swarm_command_action(invalid),
            SwarmCommandAction::Usage,
            "{invalid:?}"
        );
    }
    assert_eq!(
        STEER_AGENT_USAGE,
        "usage: /steer-agent <subagent_id> <message>"
    );
    assert_eq!(
        swarm_command_action("/steer-agentx child-1 hello"),
        SwarmCommandAction::NotCommand
    );

    let all = palette_visible_names("");
    assert!(all.contains(&"/swarm"));
    assert!(all.contains(&"/reasoning"));
    assert!(all.contains(&"/steer-agent"));
    assert_eq!(palette_visible_names("swa").first(), Some(&"/swarm"));
    assert_eq!(palette_visible_names("rea").first(), Some(&"/reasoning"));
    assert_eq!(
        palette_visible_names("steer").first(),
        Some(&"/steer-agent")
    );
    for query in ["swa", "rea", "steer", "zzzz-no-match"] {
        assert_eq!(
            palette_visible_names(&query.to_ascii_uppercase()),
            palette_visible_names(query),
            "case-insensitive palette filter changed for {query:?}"
        );
    }
    assert!(palette_visible_names("zzzz-no-match").is_empty());
    assert!(palette_visible_names("steer-agent child-1").is_empty());
}

#[tokio::test]
async fn steer_agent_sends_one_correlated_daemon_rpc_and_reports_disconnect_truthfully() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let request = receive(&mut socket).await;
        assert_eq!(request["method"], "subagent_steer");
        assert_eq!(request["req_id"], 1);
        assert_eq!(request["session_id"], "session-1");
        assert_eq!(request["handle"], "child-1");
        assert_eq!(request["action"], "queue");
        assert_eq!(request["seam"], Value::Null);
        assert_eq!(request["instruction"], "inspect the index");
        assert!(request["steering_id"].as_str().unwrap().starts_with("tui-"));
        assert!(request.get("params").is_none());
        let response = json!({
            "req_id": request["req_id"],
            "result": {
                "accepted": true,
                "session_id": "session-1",
                "handle": "child-1",
                "steering_id": request["steering_id"],
                "queued_len": 1
            }
        });
        socket
            .send(Message::Text(response.to_string().into()))
            .await
            .unwrap();
    });

    let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
    let mut pending: Option<PendingSteer> = None;
    assert_eq!(
        dispatch_steer_agent(
            &mut client,
            "session-1",
            false,
            true,
            &mut pending,
            "child-1",
            "inspect the index"
        ),
        "steer-agent sent; waiting for daemon acknowledgement"
    );
    assert!(pending.is_some());
    assert!(client.poll_frames().is_empty());
    assert_eq!(
        dispatch_steer_agent(
            &mut client,
            "session-1",
            false,
            true,
            &mut pending,
            "child-1",
            "duplicate"
        ),
        "a steer-agent request is awaiting acknowledgement; no duplicate sent"
    );
    timeout(DEADLINE, server).await.unwrap().unwrap();
    let mut acknowledgement = None;
    for _ in 0..100 {
        for frame in client.poll_frames() {
            if let kepik_tui::daemon_client::ClientFrame::Server(frame) = frame {
                if let kepik_types::ServerFrame::Response { response } = *frame {
                    acknowledgement = acknowledge_steer_request(&mut pending, &response);
                }
            }
        }
        if acknowledgement.is_some() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        acknowledgement.as_deref(),
        Some("steer-agent queued for child-1 (queue length 1)")
    );
    assert!(pending.is_none(), "acknowledged steer stayed pending");

    client.disconnect();
    let mut no_pending: Option<PendingSteer> = None;
    assert_eq!(
        dispatch_steer_agent(
            &mut client,
            "session-1",
            false,
            true,
            &mut no_pending,
            "child-1",
            "not sent"
        ),
        "daemon is disconnected; steer-agent not sent"
    );
}

/// The daemon link stays open but never acknowledges the steering request.
/// The bounded client deadline must clear the local pending request so a new
/// steer is possible, report an uncertain delivery, and never resend.
#[tokio::test]
async fn an_unacknowledged_steer_expires_without_resending_or_claiming_a_result() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    // The daemon accepts the request and stays silent: the link is open and
    // the acknowledgement never comes.
    let (first_received_tx, first_received_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let first = receive(&mut socket).await;
        assert_eq!(first["method"], "subagent_steer");
        first_received_tx.send(()).unwrap();
        // Keep the link open until the client deliberately sends the next
        // request after expiry; no response is sent for the expired request.
        let second = receive(&mut socket).await;
        assert_eq!(second["method"], "subagent_steer");
    });

    let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
    let mut pending: Option<PendingSteer> = None;
    assert_eq!(
        dispatch_steer_agent(
            &mut client,
            "session-1",
            false,
            true,
            &mut pending,
            "child-1",
            "inspect the index"
        ),
        "steer-agent sent; waiting for daemon acknowledgement"
    );
    assert!(pending.is_some());
    first_received_rx.await.unwrap();
    assert!(client.is_connected(), "the daemon link must stay open");
    // The monotonic instant the request was written at; the deadline is
    // measured from it. No sleep: the clock is advanced explicitly.
    let sent_at = pending.as_ref().expect("pending steer").sent_at();

    // Before the deadline the pending request blocks a second steer.
    assert!(expire_steer_request(&mut pending, sent_at).is_none());
    assert_eq!(
        dispatch_steer_agent(
            &mut client,
            "session-1",
            false,
            true,
            &mut pending,
            "child-1",
            "duplicate"
        ),
        "a steer-agent request is awaiting acknowledgement; no duplicate sent"
    );

    // At the deadline the local request expires with an uncertain delivery.
    let notice = expire_steer_request(&mut pending, sent_at + STEER_ACK_DEADLINE)
        .expect("the acknowledgement deadline must expire the pending request");
    assert!(notice.contains("delivery uncertain"), "{notice}");
    assert!(!notice.contains("refused"), "{notice}");
    assert!(!notice.contains("queued"), "{notice}");
    assert!(notice.contains("nothing was resent"), "{notice}");
    assert!(
        pending.is_none(),
        "the pending request survived its deadline"
    );

    // A second steer is possible again, and the daemon sees exactly one more
    // request: the expiry never resent the first one.
    assert_eq!(
        dispatch_steer_agent(
            &mut client,
            "session-1",
            false,
            true,
            &mut pending,
            "child-1",
            "second attempt"
        ),
        "steer-agent sent; waiting for daemon acknowledgement"
    );
    assert!(pending.is_some());
    server.abort();
    let _ = server.await;
}

/// A late acknowledgement for an expired request must not settle the next
/// request: the new request carries its own correlation ids.
#[tokio::test]
async fn a_late_steer_acknowledgement_does_not_settle_the_next_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (responses_sent_tx, responses_sent_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let first = receive(&mut socket).await;
        assert_eq!(first["method"], "subagent_steer");
        // The daemon answers the FIRST request only after the client gave up
        // on it (the client observes the reply only after its own deadline).
        let second = receive(&mut socket).await;
        assert_eq!(second["method"], "subagent_steer");
        assert_ne!(
            second["steering_id"], first["steering_id"],
            "the retried steer reused the expired steering id"
        );
        let late = json!({
            "req_id": first["req_id"],
            "result": {
                "accepted": true,
                "session_id": "session-1",
                "handle": "child-1",
                "steering_id": first["steering_id"],
                "queued_len": 1
            }
        });
        socket
            .send(Message::Text(late.to_string().into()))
            .await
            .unwrap();
        let second_ack = json!({
            "req_id": second["req_id"],
            "result": {
                "accepted": true,
                "session_id": "session-1",
                "handle": "child-1",
                "steering_id": second["steering_id"],
                "queued_len": 2
            }
        });
        socket
            .send(Message::Text(second_ack.to_string().into()))
            .await
            .unwrap();
        responses_sent_tx.send(()).unwrap();
    });

    let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
    let mut pending: Option<PendingSteer> = None;
    dispatch_steer_agent(
        &mut client,
        "session-1",
        false,
        true,
        &mut pending,
        "child-1",
        "first attempt",
    );
    let first_sent_at = pending.as_ref().expect("first pending steer").sent_at();
    assert!(expire_steer_request(&mut pending, first_sent_at + STEER_ACK_DEADLINE).is_some());
    assert!(pending.is_none());

    dispatch_steer_agent(
        &mut client,
        "session-1",
        false,
        true,
        &mut pending,
        "child-1",
        "second attempt",
    );
    assert!(pending.is_some());

    // The daemon answers the expired request and the live one. Only the live
    // one may be settled; the late one must settle nothing.
    responses_sent_rx.await.unwrap();
    let mut notices = Vec::new();
    for _ in 0..100 {
        for frame in client.poll_frames() {
            if let kepik_tui::daemon_client::ClientFrame::Server(frame) = frame {
                if let kepik_types::ServerFrame::Response { response } = *frame {
                    if let Some(notice) = acknowledge_steer_request(&mut pending, &response) {
                        notices.push(notice);
                    }
                }
            }
        }
        if !notices.is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        notices,
        vec!["steer-agent queued for child-1 (queue length 2)".to_owned()],
        "a late acknowledgement settled the wrong request"
    );
    assert!(pending.is_none());
    timeout(DEADLINE, server).await.unwrap().unwrap();
}

#[test]
fn steer_event_builder_preserves_the_requested_instruction() {
    let event = build_steer_event("session-1", "steer-test", "child-1", "look   here");
    assert_eq!(event.session_id, "session-1");
    assert_eq!(event.handle, "child-1");
    assert_eq!(event.steering_id, "steer-test");
    assert_eq!(event.instruction.as_deref(), Some("look   here"));
    assert_eq!(event.action, kepik_types::SubagentSteerAction::Queue);
    assert_eq!(event.seam, None);
    assert_eq!(event.journal_seq, None);
}

use futures_util::{SinkExt, StreamExt};
use kepik_tui::daemon_client::{ClientFrame, DaemonClient};
use kepik_types::{RpcRequest, ServerFrame, WireEvent};
use serde_json::{json, Value};
use std::{io, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

const DEADLINE: Duration = Duration::from_secs(3);

async fn accept_client(listener: &TcpListener) -> WebSocketStream<TcpStream> {
    let (stream, _) = listener.accept().await.unwrap();
    accept_async(stream).await.unwrap()
}

async fn receive_request(socket: &mut WebSocketStream<TcpStream>) -> RpcRequest {
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn send_json(socket: &mut WebSocketStream<TcpStream>, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn peer_close_is_acknowledged_and_ends_pending_rpc_without_waiting_for_tcp_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let (release_peer, hold_peer) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut socket = accept_client(&listener).await;
        assert_eq!(receive_request(&mut socket).await.method, "state");
        send_json(
            &mut socket,
            serde_json::to_value(WireEvent::live(
                "session",
                7,
                "text",
                json!({"text":"last"}),
            ))
            .unwrap(),
        )
        .await;
        socket.send(Message::Close(None)).await.unwrap();
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
        // Keep the server socket alive after acknowledging the close reply.
        hold_peer.await.unwrap();
    });

    let mut client = DaemonClient::connect(&endpoint).await.unwrap();
    let error = timeout(DEADLINE, client.request("state", json!({})))
        .await
        .expect("pending RPC waited for TCP EOF after WebSocket close")
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert!(!client.is_connected());
    let events = client.poll_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["text"], "last");
    release_peer.send(()).unwrap();
    timeout(DEADLINE, server).await.unwrap().unwrap();
}

#[tokio::test]
async fn rpc_timeout_preserves_unrelated_frames_and_reconnect_only_sends_attach() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut first = accept_client(&listener).await;
        let chat = receive_request(&mut first).await;
        assert_eq!(chat.method, "chat");
        assert_eq!(chat.req_id, Some(json!(1)));
        send_json(&mut first, json!({"req_id":"1","result":{"wrong":true}})).await;
        send_json(
            &mut first,
            serde_json::to_value(WireEvent::live(
                "session",
                9,
                "text",
                json!({"text":"live"}),
            ))
            .unwrap(),
        )
        .await;
        assert!(matches!(first.next().await, None | Some(Err(_))));

        let mut second = accept_client(&listener).await;
        let attach = receive_request(&mut second).await;
        assert_eq!(attach.method, "attach");
        assert_eq!(attach.req_id, Some(json!(2)));
        assert_eq!(attach.params["since_event_n"], 9);
        send_json(
            &mut second,
            json!({"req_id":attach.req_id,"result":{"attached":true}}),
        )
        .await;
        let ping = receive_request(&mut second).await;
        assert_eq!(ping.method, "ping");
        send_json(
            &mut second,
            json!({"req_id":ping.req_id,"result":{"ok":true}}),
        )
        .await;
    });

    let mut client = DaemonClient::connect(&endpoint).await.unwrap();
    let error = client
        .request_with_timeout(
            "chat",
            json!({"text":"send once"}),
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(!client.is_connected());
    let frames = client.poll_frames();
    assert_eq!(frames.len(), 2);
    assert!(matches!(&frames[0], ClientFrame::Server(frame)
        if matches!(frame.as_ref(), ServerFrame::Response { response } if response.req_id == Some(json!("1")))));
    assert!(matches!(&frames[1], ClientFrame::Server(frame)
        if matches!(frame.as_ref(), ServerFrame::Event { event } if event.payload["text"] == "live")));

    timeout(DEADLINE, async {
        let attach = client.reconnect_and_attach("session", 9).await.unwrap();
        assert_eq!(attach.result, Some(json!({"attached":true})));
        let ping = client.request("ping", json!({})).await.unwrap();
        assert_eq!(ping.result, Some(json!({"ok":true})));
        server.await.unwrap();
    })
    .await
    .unwrap();
}

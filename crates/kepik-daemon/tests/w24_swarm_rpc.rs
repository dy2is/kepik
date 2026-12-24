//! Real loopback WebSocket tests for the daemon swarm RPC boundary.

use futures_util::{SinkExt, StreamExt};
use kepik_core::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, RpcResponse, ServerFrame, SwarmBudget, WireEvent};
use serde_json::{json, Value};
use std::{fs::File, path::Path, time::Duration};
use tempfile::{tempdir, TempDir};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const DEADLINE: Duration = Duration::from_secs(10);
const SESSION: &str = "swarm-session";
const MODEL: &str = "fixture-model";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Fixture {
    state: TempDir,
    workspace: TempDir,
    daemon: Daemon,
    endpoint: String,
    stop: oneshot::Sender<()>,
    server: JoinHandle<std::io::Result<()>>,
}

impl Fixture {
    async fn start(read_only: bool) -> Self {
        let state = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.provider_base_url.clear();
        config.provider_api_key.clear();
        config.read_only_slice = read_only;
        let daemon = Daemon::new(config).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(daemon.clone().serve_listener_until(
            listener,
            async {
                let _ = stopped.await;
            },
            DEADLINE,
        ));
        Self {
            state,
            workspace,
            daemon,
            endpoint,
            stop,
            server,
        }
    }

    async fn connect(&self) -> Socket {
        timeout(DEADLINE, connect_async(&self.endpoint))
            .await
            .unwrap()
            .unwrap()
            .0
    }

    async fn create(&self, socket: &mut Socket, session: &str) {
        let result = ok(rpc(
            socket,
            "new",
            json!({"cwd": self.workspace.path(), "session_id": session, "model": MODEL}),
        )
        .await);
        assert_eq!(result["session"]["session_id"], session);
    }

    async fn shutdown(self) {
        self.stop.send(()).unwrap();
        join_server(self.server).await;
    }
}

async fn join_server(server: JoinHandle<std::io::Result<()>>) {
    timeout(DEADLINE, server)
        .await
        .expect("shutdown deadline")
        .unwrap()
        .unwrap();
}

async fn rpc(socket: &mut Socket, method: &str, params: Value) -> RpcResponse {
    timeout(DEADLINE, async {
        socket
            .send(Message::Text(
                serde_json::to_string(&RpcRequest::new(method, method, params))
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
        loop {
            if let ServerFrame::Response { response } = frame(socket).await {
                assert_eq!(response.req_id, Some(json!(method)));
                return response;
            }
        }
    })
    .await
    .expect("RPC deadline")
}

async fn frame(socket: &mut Socket) -> ServerFrame {
    timeout(DEADLINE, async {
        loop {
            if let Message::Text(text) = socket.next().await.expect("socket open").unwrap() {
                return serde_json::from_str(&text).expect("valid server frame");
            }
        }
    })
    .await
    .expect("frame deadline")
}

async fn swarm_event(socket: &mut Socket, kind: &str, handle: &str) -> WireEvent {
    match frame(socket).await {
        ServerFrame::Event { event } => {
            assert_eq!(event.event, kind);
            assert_eq!(event.handle.as_deref(), Some(handle));
            assert_eq!(event.session_id, SESSION);
            event
        }
        other => panic!("expected {kind} event, got {other:?}"),
    }
}

fn ok(response: RpcResponse) -> Value {
    assert!(response.error.is_none(), "{response:?}");
    response.result.unwrap()
}

fn refused(response: RpcResponse, code: &str) -> String {
    assert!(response.result.is_none(), "{response:?}");
    let error = response.error.unwrap();
    assert_eq!(error.code, code, "{error:?}");
    error.message
}

fn spawn(handle: &str, prefix: &str, access: &str) -> Value {
    json!({"session_id": SESSION, "handle": handle, "task": "Inspect fixture",
        "model": MODEL, "depth": 1, "budget": SwarmBudget::default(),
        "lease": {"subagent_id": handle, "prefix": prefix, "access_mode": access, "issued_seq": 1}})
}

fn steer(handle: &str, id: &str, seam: &str) -> Value {
    json!({"session_id": SESSION, "handle": handle, "steering_id": id,
        "action": "queue", "seam": seam, "instruction": "Check the fixture index"})
}

fn swarm_rows(state: &Path, session: &str) -> Vec<Value> {
    Journal::open_existing(state, session)
        .unwrap()
        .read_all()
        .unwrap()
        .into_iter()
        .filter(|row| row.kind().is_some_and(|kind| kind.starts_with("subagent_")))
        .map(|row| Value::Object(row.fields))
        .collect()
}

#[tokio::test]
async fn swarm_requires_attachment_to_the_target_session() {
    let fixture = Fixture::start(false).await;
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;
    let mut other = fixture.connect().await;
    let commands = [
        ("subagent_spawn", spawn("child", "fixtures", "read_write")),
        ("subagent_steer", steer("child", "first", "seam_a")),
    ];
    for (method, params) in &commands {
        refused(
            rpc(&mut other, method, params.clone()).await,
            "not_attached",
        );
        refused(
            fixture
                .daemon
                .handle_request(RpcRequest::new(*method, *method, params.clone()))
                .await,
            "not_attached",
        );
    }
    fixture.create(&mut other, "other-session").await;
    for (method, params) in commands {
        refused(rpc(&mut other, method, params).await, "not_attached");
    }
    assert!(swarm_rows(fixture.state.path(), SESSION).is_empty());
    assert!(swarm_rows(fixture.state.path(), "other-session").is_empty());
    fixture.shutdown().await;
}

#[tokio::test]
async fn read_only_slice_refuses_even_read_only_swarm_leases() {
    let fixture = Fixture::start(true).await;
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket, SESSION).await;
    refused(
        rpc(
            &mut socket,
            "subagent_spawn",
            spawn("child", "fixtures", "read_only"),
        )
        .await,
        "read_only_slice",
    );
    refused(
        rpc(
            &mut socket,
            "subagent_steer",
            steer("child", "first", "seam_a"),
        )
        .await,
        "read_only_slice",
    );
    assert!(swarm_rows(fixture.state.path(), SESSION).is_empty());
    fixture.shutdown().await;
}

#[tokio::test]
async fn overlapping_reads_can_coexist_but_writes_are_exclusive() {
    let fixture = Fixture::start(false).await;
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket, SESSION).await;
    for (handle, prefix, access, count) in [
        ("reader-a", "fixtures", "read_only", 1),
        ("reader-b", "fixtures/nested", "read_only", 2),
        ("writer", "output", "read_write", 3),
    ] {
        assert_eq!(
            ok(rpc(&mut socket, "subagent_spawn", spawn(handle, prefix, access)).await)
                ["active_children"],
            count
        );
    }
    for (handle, prefix) in [
        ("write-over-read", "fixtures/nested"),
        ("write-over-write", "output/nested"),
    ] {
        assert!(refused(
            rpc(
                &mut socket,
                "subagent_spawn",
                spawn(handle, prefix, "read_write")
            )
            .await,
            "subagent_spawn"
        )
        .contains("territory lease conflict"));
    }
    let rows = swarm_rows(fixture.state.path(), SESSION);
    assert_eq!(
        rows.iter()
            .map(|row| row["handle"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["reader-a", "reader-b", "writer"]
    );
    assert_eq!(
        std::fs::read_dir(fixture.workspace.path()).unwrap().count(),
        0
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn attached_observer_receives_spawn_then_fifo_steering() {
    let fixture = Fixture::start(false).await;
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;
    let mut observer = fixture.connect().await;
    ok(rpc(&mut observer, "attach", json!({"session_id": SESSION})).await);

    let mut payload = spawn("child", "fixtures", "read_only");
    payload.as_object_mut().unwrap().remove("session_id");
    payload["sid"] = json!(SESSION);
    payload["event"] = json!("turn_end");
    payload["payload"] = json!({"unexpected": true});
    payload["future_field"] = json!("kept");
    let accepted = ok(rpc(&mut owner, "subagent_spawn", payload).await);
    let event = swarm_event(&mut observer, "subagent_spawn", "child").await;
    assert_eq!(event.event_n, accepted["event_n"].as_u64());
    assert_eq!(event.payload["future_field"], "kept");
    assert!(event.journal_n.is_none());
    let mut previous = event.event_n.unwrap();
    let mut accepted_rows = vec![accepted["journal_n"].clone()];
    for (id, seam, count) in [("first", "seam_c", 1), ("second", "seam_a", 2)] {
        let mut payload = steer("child", id, seam);
        payload["journal_seq"] = json!(999_999);
        let accepted = ok(rpc(&mut owner, "subagent_steer", payload).await);
        assert_eq!(accepted["queued_len"], count);
        let event = swarm_event(&mut observer, "subagent_steer", "child").await;
        let n = event.event_n.unwrap();
        assert!(n > previous);
        assert_eq!(accepted["event_n"], n);
        assert_eq!(event.payload["steering_id"], id);
        assert_eq!(event.payload["seam"], seam);
        assert_eq!(event.payload["journal_seq"], accepted["journal_n"]);
        assert_ne!(event.payload["journal_seq"], 999_999);
        accepted_rows.push(accepted["journal_n"].clone());
        previous = n;
    }
    let rows = swarm_rows(fixture.state.path(), SESSION);
    assert_eq!(
        rows.iter().map(|row| row["n"].clone()).collect::<Vec<_>>(),
        accepted_rows
    );
    assert_eq!(rows[1]["steering_id"], "first");
    assert_eq!(rows[2]["steering_id"], "second");
    assert!(rows[1].get("journal_seq").is_none());
    fixture.shutdown().await;
}

#[tokio::test]
async fn last_disconnect_releases_lease_and_shutdown_releases_replacement() {
    let fixture = Fixture::start(false).await;
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;
    let mut observer = fixture.connect().await;
    ok(rpc(&mut observer, "attach", json!({"session_id": SESSION})).await);
    let mut events = fixture.daemon.subscribe_events();
    ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("original", "fixtures", "read_write"),
    )
    .await);
    swarm_event(&mut observer, "subagent_spawn", "original").await;
    owner.close(None).await.unwrap();
    // A remaining client must keep the lease active and steerable.
    ok(rpc(
        &mut observer,
        "subagent_steer",
        steer("original", "first", "seam_a"),
    )
    .await);
    observer.close(None).await.unwrap();
    let lifecycle = async {
        loop {
            let event = events.recv().await.unwrap();
            if event.event == "subagent_lease_released" {
                break event;
            }
        }
    };
    let released = timeout(DEADLINE, lifecycle).await.unwrap();
    let terminal = timeout(DEADLINE, events.recv()).await.unwrap().unwrap();
    assert_eq!(released.handle.as_deref(), Some("original"));
    assert_eq!(released.payload["lease"]["revoked"], true);
    assert_eq!(released.payload["reason"], "client_disconnect");
    assert_eq!(terminal.event, "subagent_terminal");
    assert_eq!(terminal.payload["status"], "disconnected");
    assert!(released.event_n.unwrap() < terminal.event_n.unwrap());

    let mut replacement = fixture.connect().await;
    ok(rpc(&mut replacement, "attach", json!({"session_id": SESSION})).await);
    ok(rpc(
        &mut replacement,
        "subagent_spawn",
        spawn("replacement", "fixtures", "read_write"),
    )
    .await);
    let state = fixture.state.path().to_owned();
    fixture.stop.send(()).unwrap();
    join_server(fixture.server).await;
    let rows = swarm_rows(&state, SESSION);
    let finishes: Vec<_> = rows
        .iter()
        .filter(|row| row["kind"] == "subagent_finish")
        .collect();
    assert_eq!(finishes.len(), 2);
    assert_eq!(finishes[0]["handle"], "original");
    assert_eq!(finishes[0]["status"], "disconnected");
    assert_eq!(finishes[1]["handle"], "replacement");
    assert_eq!(finishes[1]["status"], "shutdown");
    assert!(finishes.iter().all(|row| row["report_ok"] == false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draining_socket_refuses_spawn_and_steer_without_rows() {
    let fixture = Fixture::start(false).await;
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket, SESSION).await;
    ok(rpc(
        &mut socket,
        "subagent_spawn",
        spawn("original", "fixtures", "read_write"),
    )
    .await);

    // Hold the journal append in actor cleanup so drain cannot close the
    // socket before we observe the typed refusal. No sleeps or live provider.
    let journal = Journal::open_existing(fixture.state.path(), SESSION).unwrap();
    let lock = File::open(journal.events_path().with_file_name(".journal.lock")).unwrap();
    lock.lock().unwrap();
    fixture.stop.send(()).unwrap();
    let params = spawn("late", "output", "read_only");
    timeout(DEADLINE, async {
        loop {
            let response = fixture
                .daemon
                .handle_request(RpcRequest::new("probe", "subagent_spawn", params.clone()))
                .await;
            let code = response.error.unwrap().code;
            if code == "daemon_draining" {
                break;
            }
            assert_eq!(code, "not_attached");
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("draining flag not set");
    refused(
        rpc(&mut socket, "subagent_spawn", params).await,
        "daemon_draining",
    );
    refused(
        rpc(
            &mut socket,
            "subagent_steer",
            steer("original", "late", "seam_a"),
        )
        .await,
        "daemon_draining",
    );
    drop(lock);
    join_server(fixture.server).await;
    let rows = swarm_rows(fixture.state.path(), SESSION);
    assert_eq!(
        rows.iter()
            .map(|row| (
                row["kind"].as_str().unwrap(),
                row["handle"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            ("subagent_spawn", "original"),
            ("subagent_finish", "original")
        ]
    );
}

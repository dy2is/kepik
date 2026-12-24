//! Real loopback WebSocket tests for the Sub-Agents vNext report/progress
//! RPC boundary (`w30-daemon-swarm-report`).
//!
//! The lane closes the Sub-Agents vNext control plane over the real WebSocket
//! ingress: `subagent_spawn` and `subagent_steer` were already wired by
//! `w24-daemon-swarm-rpc`; this file covers `subagent_progress` and
//! `subagent_report`.
//!
//! The load-bearing invariant is evidence honesty. A report that claims
//! completion must carry evidence the daemon can back against the session
//! workspace. An unbacked or malformed report is
//! refused with a typed error, the child's territory lease STAYS HELD, and no
//! lease-release frame is emitted. Only an accepted, verified report releases
//! the lease, and after that release a second child can cleanly acquire a
//! `read_write` lease over the same territory.

use futures_util::{SinkExt, StreamExt};
use kepik_core::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, RpcResponse, ServerFrame, SwarmBudget, WireEvent};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    path::Path,
    time::Duration,
};
use tempfile::{tempdir, TempDir};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const DEADLINE: Duration = Duration::from_secs(10);
const SESSION: &str = "swarm-report-session";
const MODEL: &str = "fixture-model";
/// Workspace-relative evidence artifact cited by the reports.
const EVIDENCE_PATH: &str = "fixtures/evidence.txt";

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

    /// Creates the session and attaches the socket to it.
    async fn create(&self, socket: &mut Socket, session: &str) {
        let result = ok(rpc(
            socket,
            "new",
            json!({"cwd": self.workspace.path(), "session_id": session, "model": MODEL}),
        )
        .await);
        assert_eq!(result["session"]["session_id"], session);
    }

    /// Writes the workspace artifact the reports cite and returns its bytes.
    fn write_evidence(&self) -> String {
        let path = self.workspace.path().join(EVIDENCE_PATH);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let content = "alpha\nbravo\ncharlie\n";
        fs::write(&path, content).unwrap();
        "bravo\ncharlie".to_owned()
    }

    fn evidence_digest(content: &str) -> String {
        kepik_core::tools::scratch_cas::sha256_hex(content.as_bytes())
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

/// Reads the next live frame and asserts it is the expected swarm event.
async fn expect_event(socket: &mut Socket, kind: &str, handle: &str) -> WireEvent {
    match frame(socket).await {
        ServerFrame::Event { event } => {
            assert_eq!(event.event, kind, "unexpected event: {event:?}");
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

fn progress(handle: &str, step_n: u32, tokens_used: u64, status: &str) -> Value {
    json!({"session_id": SESSION, "handle": handle, "step_n": step_n,
        "tokens_used": tokens_used, "status": status})
}

/// A report envelope whose evidence cites the workspace artifact with the
/// supplied digest.
fn report(handle: &str, digest: &str, report_ok: bool) -> Value {
    json!({"session_id": SESSION, "handle": handle, "report_ok": report_ok,
        "verified_count": 1, "unverified_count": 0,
        "sections": {"answer": "Inspected the fixture", "confidence": "high"},
        "evidence_refs": [{"kind": "file", "path_or_uri": EVIDENCE_PATH,
            "sha256": digest, "verified": true, "line_range": {"start": 2, "end": 3}}]})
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

fn finish_rows(state: &Path, session: &str) -> Vec<Value> {
    swarm_rows(state, session)
        .into_iter()
        .filter(|row| row["kind"] == "subagent_finish")
        .collect()
}

/// The full lifecycle over a real WebSocket: spawn with a `read_write` lease,
/// progress, a rejected unbacked report that keeps the lease, then a valid
/// evidence-carrying report that releases the lease, and finally a second
/// child that cleanly acquires the released territory.
#[tokio::test]
async fn report_lifecycle_releases_the_lease_and_frees_the_territory() {
    let fixture = Fixture::start(false).await;
    let content = fixture.write_evidence();
    let digest = Fixture::evidence_digest(&content);
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;
    let mut observer = fixture.connect().await;
    ok(rpc(&mut observer, "attach", json!({"session_id": SESSION})).await);

    // 1. Spawn the child with a read_write lease over `fixtures`.
    let spawned = ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("child", "fixtures", "read_write"),
    )
    .await);
    assert_eq!(spawned["active_children"], 1);
    let spawn_event = expect_event(&mut observer, "subagent_spawn", "child").await;
    assert_eq!(spawn_event.event_n, spawned["event_n"].as_u64());

    // 2. Progress is accepted and published on the ordered live stream.
    let progressed = ok(rpc(
        &mut owner,
        "subagent_progress",
        progress("child", 3, 120, "running"),
    )
    .await);
    assert_eq!(progressed["accepted"], true);
    assert_eq!(progressed["step_n"], 3);
    assert_eq!(progressed["tokens_used"], 120);
    let progress_event = expect_event(&mut observer, "subagent_progress", "child").await;
    assert_eq!(progress_event.event_n, progressed["event_n"].as_u64());
    assert_eq!(progress_event.payload["status"], "running");

    // 3. An unbacked report (digest does not match the workspace artifact) is
    //    refused, and the lease stays held.
    let message = refused(
        rpc(
            &mut owner,
            "subagent_report",
            report("child", &"0".repeat(64), true),
        )
        .await,
        "subagent_report",
    );
    assert!(
        message.contains("unbacked"),
        "expected an unbacked-evidence refusal, got: {message}"
    );
    // The lease is still held: a second read_write lease over the same
    // territory is refused with a lease conflict.
    let conflict = refused(
        rpc(
            &mut owner,
            "subagent_spawn",
            spawn("intruder", "fixtures", "read_write"),
        )
        .await,
        "subagent_spawn",
    );
    assert!(
        conflict.contains("territory lease conflict"),
        "expected the lease to stay held, got: {conflict}"
    );
    // No terminal row and no lease release were recorded for the child.
    assert!(finish_rows(fixture.state.path(), SESSION).is_empty());

    // 4. A valid report is verified even without a client verification claim.
    let mut backed = report("child", &digest, true);
    backed["verified_count"] = json!(0);
    backed["evidence_refs"][0]["verified"] = json!(false);
    let accepted = ok(rpc(&mut owner, "subagent_report", backed).await);
    assert_eq!(accepted["accepted"], true);
    assert_eq!(accepted["status"], "completed");
    assert_eq!(accepted["all_evidence_verified"], true);
    assert_eq!(accepted["active_children"], 0);
    assert_eq!(accepted["verified_count"], 1);

    let report_event = expect_event(&mut observer, "subagent_report", "child").await;
    let released_event = expect_event(&mut observer, "subagent_lease_released", "child").await;
    let terminal_event = expect_event(&mut observer, "subagent_terminal", "child").await;
    assert!(spawn_event.event_n < progress_event.event_n);
    assert!(progress_event.event_n < report_event.event_n);
    assert_eq!(report_event.event_n, accepted["report_event_n"].as_u64());
    assert_eq!(
        terminal_event.event_n,
        accepted["terminal_event_n"].as_u64()
    );
    assert!(report_event.event_n.unwrap() < released_event.event_n.unwrap());
    assert!(released_event.event_n.unwrap() < terminal_event.event_n.unwrap());
    assert_eq!(released_event.payload["lease"]["revoked"], true);
    assert_eq!(released_event.payload["reason"], "completed");
    assert_eq!(terminal_event.payload["status"], "completed");
    assert_eq!(terminal_event.payload["leases_released"], 1);
    // The published report carries the daemon-verified evidence, not the
    // client's claim.
    assert_eq!(report_event.payload["verified_count"], 1);
    assert_eq!(report_event.payload["unverified_count"], 0);
    assert_eq!(report_event.payload["evidence_refs"][0]["verified"], true);

    // 5. The released territory is acquirable again by a second child.
    let reacquired = ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("next-child", "fixtures", "read_write"),
    )
    .await);
    assert_eq!(reacquired["active_children"], 1);
    expect_event(&mut observer, "subagent_spawn", "next-child").await;

    // Durable truth: one spawn, one finish, one second spawn.
    let rows = swarm_rows(fixture.state.path(), SESSION);
    let kinds: Vec<_> = rows
        .iter()
        .map(|row| row["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds,
        ["subagent_spawn", "subagent_finish", "subagent_spawn"]
    );
    assert_eq!(rows[1]["handle"], "child");
    assert_eq!(rows[1]["status"], "completed");
    assert_eq!(rows[1]["report_ok"], true);
    assert_eq!(rows[1]["verified_count"], 1);

    fixture.shutdown().await;
}

#[tokio::test]
async fn failed_finish_append_keeps_the_child_active_and_the_lease_held() {
    let fixture = Fixture::start(false).await;
    let digest = Fixture::evidence_digest(&fixture.write_evidence());
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;
    let mut observer = fixture.connect().await;
    ok(rpc(&mut observer, "attach", json!({"session_id": SESSION})).await);
    ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("child", "fixtures", "read_write"),
    )
    .await);
    expect_event(&mut observer, "subagent_spawn", "child").await;

    // A pending restore intent makes journal appends fail closed.
    let journal = Journal::open_existing(fixture.state.path(), SESSION).unwrap();
    let intent = journal.events_path().with_file_name(".restore-intent.json");
    fs::write(&intent, "{}").unwrap();
    assert!(refused(
        rpc(
            &mut owner,
            "subagent_report",
            report("child", &digest, true)
        )
        .await,
        "subagent_report",
    )
    .contains("pending restore intent"));
    fs::remove_file(intent).unwrap();

    assert!(finish_rows(fixture.state.path(), SESSION).is_empty());
    assert!(refused(
        rpc(
            &mut owner,
            "subagent_spawn",
            spawn("overlap", "fixtures", "read_write")
        )
        .await,
        "subagent_spawn",
    )
    .contains("territory lease conflict"));
    let accepted = ok(rpc(
        &mut owner,
        "subagent_report",
        report("child", &digest, true),
    )
    .await);
    let event = expect_event(&mut observer, "subagent_report", "child").await;
    assert_eq!(event.event_n, accepted["report_event_n"].as_u64());
    expect_event(&mut observer, "subagent_lease_released", "child").await;
    assert_eq!(finish_rows(fixture.state.path(), SESSION).len(), 1);
    fixture.shutdown().await;
}

/// A report that claims completion without any evidence reference is refused,
/// and a report whose tallies claim more evidence than it carries is refused
/// as malformed. Neither releases the lease.
#[tokio::test]
async fn unbacked_and_malformed_reports_are_refused_and_keep_the_lease() {
    let fixture = Fixture::start(false).await;
    let content = fixture.write_evidence();
    let digest = Fixture::evidence_digest(&content);
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;

    ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("child", "fixtures", "read_write"),
    )
    .await);

    // No evidence at all, but the report claims success.
    let mut bare = report("child", &digest, true);
    bare.as_object_mut().unwrap().remove("evidence_refs");
    let message = refused(
        rpc(&mut owner, "subagent_report", bare).await,
        "subagent_report",
    );
    assert!(
        message.contains("unbacked"),
        "expected an unbacked refusal, got: {message}"
    );

    // Tallies claim more evidence than the report carries.
    let mut inflated = report("child", &digest, true);
    inflated["verified_count"] = json!(7);
    inflated["unverified_count"] = json!(5);
    let message = refused(
        rpc(&mut owner, "subagent_report", inflated).await,
        "subagent_report",
    );
    assert!(
        message.contains("malformed"),
        "expected a malformed refusal, got: {message}"
    );

    // A malformed digest is refused as malformed.
    let mut bad_digest = report("child", "not-a-digest", true);
    bad_digest["evidence_refs"][0]["sha256"] = json!("zzzz");
    let message = refused(
        rpc(&mut owner, "subagent_report", bad_digest).await,
        "subagent_report",
    );
    assert!(
        message.contains("malformed"),
        "expected a malformed refusal, got: {message}"
    );

    // The lease survived every refusal.
    let conflict = refused(
        rpc(
            &mut owner,
            "subagent_spawn",
            spawn("intruder", "fixtures", "read_write"),
        )
        .await,
        "subagent_spawn",
    );
    assert!(conflict.contains("territory lease conflict"));
    assert!(finish_rows(fixture.state.path(), SESSION).is_empty());

    fixture.shutdown().await;
}

/// A report can fail the task while carrying backed evidence. A report with
/// no evidence is refused even if it declares failure.
#[tokio::test]
async fn failure_report_terminates_as_failed_and_releases_the_lease() {
    let fixture = Fixture::start(false).await;
    let digest = Fixture::evidence_digest(&fixture.write_evidence());
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;

    ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("child", "fixtures", "read_write"),
    )
    .await);

    let mut failure = report("child", &digest, false);
    failure["error"] = json!("Stopped before completing the task");
    let mut bare = failure.clone();
    bare["evidence_refs"] = json!([]);
    assert!(refused(
        rpc(&mut owner, "subagent_report", bare).await,
        "subagent_report"
    )
    .contains("unbacked"));
    let accepted = ok(rpc(&mut owner, "subagent_report", failure).await);
    assert_eq!(accepted["status"], "failed");
    assert_eq!(accepted["report_ok"], false);
    assert_eq!(accepted["verified_count"], 1);
    assert_eq!(accepted["active_children"], 0);

    let finishes = finish_rows(fixture.state.path(), SESSION);
    assert_eq!(finishes.len(), 1);
    assert_eq!(finishes[0]["status"], "failed");
    assert_eq!(finishes[0]["report_ok"], false);
    assert_eq!(finishes[0]["error"], "Stopped before completing the task");

    // The territory is free again.
    let reacquired = ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("next-child", "fixtures", "read_write"),
    )
    .await);
    assert_eq!(reacquired["active_children"], 1);

    fixture.shutdown().await;
}

/// Progress and report are refused when the calling socket is not attached to
/// the target session, including through the socket-less request path.
#[tokio::test]
async fn progress_and_report_require_attachment_to_the_target_session() {
    let fixture = Fixture::start(false).await;
    let content = fixture.write_evidence();
    let digest = Fixture::evidence_digest(&content);
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;
    let mut other = fixture.connect().await;

    let commands = [
        ("subagent_progress", progress("child", 1, 10, "running")),
        ("subagent_report", report("child", &digest, true)),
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

    // Nothing was recorded for the target session.
    assert!(swarm_rows(fixture.state.path(), SESSION).is_empty());
    assert!(swarm_rows(fixture.state.path(), "other-session").is_empty());

    fixture.shutdown().await;
}

/// Progress and report for a child that was never spawned are refused with a
/// typed error, and no row is written.
#[tokio::test]
async fn unknown_child_progress_and_report_are_refused() {
    let fixture = Fixture::start(false).await;
    let content = fixture.write_evidence();
    let digest = Fixture::evidence_digest(&content);
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;

    let message = refused(
        rpc(
            &mut owner,
            "subagent_progress",
            progress("ghost", 1, 10, "running"),
        )
        .await,
        "subagent_progress",
    );
    assert!(
        message.contains("unknown or inactive subagent"),
        "expected an unknown-child refusal, got: {message}"
    );

    let message = refused(
        rpc(
            &mut owner,
            "subagent_report",
            report("ghost", &digest, true),
        )
        .await,
        "subagent_report",
    );
    assert!(
        message.contains("unknown or inactive subagent"),
        "expected an unknown-child refusal, got: {message}"
    );

    assert!(swarm_rows(fixture.state.path(), SESSION).is_empty());

    fixture.shutdown().await;
}

/// A draining daemon refuses progress and report with the typed
/// `daemon_draining` code and writes no rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draining_socket_refuses_progress_and_report_without_rows() {
    let fixture = Fixture::start(false).await;
    let content = fixture.write_evidence();
    let digest = Fixture::evidence_digest(&content);
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket, SESSION).await;
    ok(rpc(
        &mut socket,
        "subagent_spawn",
        spawn("original", "fixtures", "read_write"),
    )
    .await);

    // Hold the journal append in actor cleanup so the drain cannot close the
    // socket before the typed refusal is observed. No sleeps, no live provider.
    let journal = Journal::open_existing(fixture.state.path(), SESSION).unwrap();
    let lock = File::open(journal.events_path().with_file_name(".journal.lock")).unwrap();
    lock.lock().unwrap();
    fixture.stop.send(()).unwrap();
    let params = progress("original", 2, 20, "running");
    timeout(DEADLINE, async {
        loop {
            let response = fixture
                .daemon
                .handle_request(RpcRequest::new(
                    "probe",
                    "subagent_progress",
                    params.clone(),
                ))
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
        rpc(&mut socket, "subagent_progress", params).await,
        "daemon_draining",
    );
    refused(
        rpc(
            &mut socket,
            "subagent_report",
            report("original", &digest, true),
        )
        .await,
        "daemon_draining",
    );
    drop(lock);
    join_server(fixture.server).await;

    let rows = swarm_rows(fixture.state.path(), SESSION);
    let finishes: Vec<_> = rows
        .iter()
        .filter(|row| row["kind"] == "subagent_finish")
        .collect();
    // Only the drain's own release of the still-active child.
    assert_eq!(finishes.len(), 1);
    assert_eq!(finishes[0]["handle"], "original");
    assert_eq!(finishes[0]["status"], "shutdown");
}

/// The read-only slice refuses the whole swarm family, progress and report
/// included, so no child can be completed through the read-only surface.
#[tokio::test]
async fn read_only_slice_refuses_progress_and_report() {
    let fixture = Fixture::start(true).await;
    let content = fixture.write_evidence();
    let digest = Fixture::evidence_digest(&content);
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket, SESSION).await;

    refused(
        rpc(
            &mut socket,
            "subagent_progress",
            progress("child", 1, 10, "running"),
        )
        .await,
        "read_only_slice",
    );
    refused(
        rpc(
            &mut socket,
            "subagent_report",
            report("child", &digest, true),
        )
        .await,
        "read_only_slice",
    );
    assert!(swarm_rows(fixture.state.path(), SESSION).is_empty());

    fixture.shutdown().await;
}

/// Progress beyond the child's budget cap is refused and no frame is emitted.
#[tokio::test]
async fn progress_beyond_the_budget_cap_is_refused() {
    let fixture = Fixture::start(false).await;
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;
    let mut observer = fixture.connect().await;
    ok(rpc(&mut observer, "attach", json!({"session_id": SESSION})).await);

    ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("child", "fixtures", "read_write"),
    )
    .await);
    expect_event(&mut observer, "subagent_spawn", "child").await;

    // The default step cap is 50; step 51 is over budget.
    let message = refused(
        rpc(
            &mut owner,
            "subagent_progress",
            progress("child", 51, 10, "running"),
        )
        .await,
        "subagent_progress",
    );
    assert!(
        message.contains("step_cap"),
        "expected a budget refusal, got: {message}"
    );

    // No progress frame was published for the refused update.
    let ok_progress = ok(rpc(
        &mut owner,
        "subagent_progress",
        progress("child", 2, 20, "running"),
    )
    .await);
    let event = expect_event(&mut observer, "subagent_progress", "child").await;
    assert_eq!(event.event_n, ok_progress["event_n"].as_u64());
    assert_eq!(event.payload["step_n"], 2);

    fixture.shutdown().await;
}

/// The workspace root of a session is the one the report evidence resolves
/// against; evidence that escapes it is refused.
#[tokio::test]
async fn evidence_outside_the_session_workspace_is_refused() {
    let fixture = Fixture::start(false).await;
    let outside = tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    fs::write(&secret, "outside the workspace\n").unwrap();
    let digest = Fixture::evidence_digest("outside the workspace\n");
    let mut owner = fixture.connect().await;
    fixture.create(&mut owner, SESSION).await;

    ok(rpc(
        &mut owner,
        "subagent_spawn",
        spawn("child", "fixtures", "read_write"),
    )
    .await);

    // A parent-traversal path out of the workspace.
    let mut escaping = report("child", &digest, true);
    escaping["evidence_refs"][0]["path_or_uri"] = json!("../secret.txt");
    let message = refused(
        rpc(&mut owner, "subagent_report", escaping).await,
        "subagent_report",
    );
    assert!(
        message.contains("unbacked"),
        "expected an unbacked refusal for an escaping path, got: {message}"
    );

    // An absolute path is not workspace-relative.
    let mut absolute = report("child", &digest, true);
    absolute["evidence_refs"][0]["path_or_uri"] = json!(secret.to_string_lossy());
    let message = refused(
        rpc(&mut owner, "subagent_report", absolute).await,
        "subagent_report",
    );
    assert!(
        message.contains("unbacked"),
        "expected an unbacked refusal for an absolute path, got: {message}"
    );

    // The lease survived both refusals.
    let conflict = refused(
        rpc(
            &mut owner,
            "subagent_spawn",
            spawn("intruder", "fixtures", "read_write"),
        )
        .await,
        "subagent_spawn",
    );
    assert!(conflict.contains("territory lease conflict"));
    assert!(finish_rows(fixture.state.path(), SESSION).is_empty());

    fixture.shutdown().await;
}

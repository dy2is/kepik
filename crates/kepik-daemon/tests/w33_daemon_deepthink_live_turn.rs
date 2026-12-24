//! w33 — daemon DeepThink live-turn integration tests.
//!
//! The fixture uses disposable local state and only scripted adapters or a
//! synthetic loopback provider.

use futures_util::{SinkExt, StreamExt};
use kepik_core::engine::deepthink::{
    AuditVerdict, Candidate, ColdRoomFalsifier, ColdRoomRequest, DeepThinkCaller, DepthSignals,
    EvidenceExcerpt, EvidenceQuote,
};
use kepik_core::tools::scratch_cas::{ScratchLimits, SessionScratch};
use kepik_core::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, RpcResponse, ServerFrame, WireEvent};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::{tempdir, tempdir_in, TempDir};
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const DEADLINE: Duration = Duration::from_secs(10);
const SESSION: &str = "w33-controller";
const MODEL: &str = "fixture-model";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Fixture {
    state: TempDir,
    effects: TempDir,
    workspace: std::path::PathBuf,
    scratch: TempDir,
    daemon: Daemon,
    endpoint: String,
    stop: oneshot::Sender<()>,
    server: JoinHandle<std::io::Result<()>>,
}

impl Fixture {
    async fn start(deepthink: bool, staged: bool, provider_base: Option<String>) -> Self {
        Self::start_with_controller(deepthink, staged, provider_base, false, Vec::new()).await
    }

    /// `controller` turns on the core controller through the explicit config
    /// switch (the production path, with no scripted adapters installed).
    /// `evidence_files` is the operator-selected, workspace-relative list the
    /// production controller may read.
    async fn start_with_controller(
        deepthink: bool,
        staged: bool,
        provider_base: Option<String>,
        controller: bool,
        evidence_files: Vec<String>,
    ) -> Self {
        let state = tempdir().unwrap();
        let effects = tempdir().unwrap();
        let workspace = effects.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(
            workspace.join("evidence.txt"),
            "The fixture ledger records exactly two completed items.\n",
        )
        .unwrap();
        // A second workspace file the operator did NOT select. It must never
        // reach the provider.
        std::fs::write(
            workspace.join("unselected.txt"),
            "UNSELECTED SECRET MARKER never reaches the provider.\n",
        )
        .unwrap();
        let scratch = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        // These fixture settings win over any provider environment. Scripted
        // adapters do not call a provider at all.
        let base = provider_base.unwrap_or_else(|| "http://127.0.0.1:0".to_owned());
        config.provider_base_url = base.clone();
        config.provider_api_key = "fixture-key".into();
        std::fs::write(
            state.path().join("settings.json"),
            json!({"KEPIK_BASE_URL": base, "KEPIK_API_KEY": "fixture-key"}).to_string(),
        )
        .unwrap();
        if staged {
            config.enable_staged_effects(effects.path()).unwrap();
        }
        config.deepthink_enabled = deepthink;
        config.scratch_root = Some(scratch.path().canonicalize().unwrap());
        config.configure_deepthink_controller(controller).unwrap();
        if controller {
            let home = state.path().join("fixture-home");
            std::fs::create_dir(&home).unwrap();
            config
                .configure_deepthink_evidence_workspace(&workspace, &home)
                .unwrap();
        }
        if !evidence_files.is_empty() {
            config
                .configure_deepthink_evidence_files(evidence_files)
                .unwrap();
        }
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
            effects,
            workspace,
            scratch,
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

    async fn create(&self, socket: &mut Socket) {
        Self::create_in(socket, &self.workspace).await;
    }

    async fn create_in(socket: &mut Socket, cwd: &Path) {
        let result = ok(rpc(
            socket,
            "new",
            json!({"cwd": cwd, "session_id": SESSION, "model": MODEL}),
        )
        .await);
        assert_eq!(result["session"]["session_id"], SESSION);
    }

    fn assert_admission_refusal(&self, response: RpcResponse, reason: &str) {
        assert_eq!(
            response.error.expect("chat admission should fail").message,
            reason
        );
        assert!(telemetry_rows(self.state.path(), SESSION).is_empty());
        assert!(!self.daemon.is_deepthink_thinking_locked(SESSION));
        assert_eq!(std::fs::read_dir(self.scratch.path()).unwrap().count(), 0);
    }

    async fn shutdown(self) {
        self.stop.send(()).unwrap();
        timeout(DEADLINE, self.server)
            .await
            .expect("server shutdown deadline")
            .unwrap()
            .unwrap();
    }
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

async fn next_event(socket: &mut Socket) -> WireEvent {
    loop {
        if let ServerFrame::Event { event } = frame(socket).await {
            if event.session_id == SESSION {
                return event;
            }
        }
    }
}

fn ok(response: RpcResponse) -> Value {
    assert!(response.error.is_none(), "{response:?}");
    response.result.unwrap()
}

fn ready<'a, T: Send + 'a>(value: T) -> kepik_core::engine::deepthink::CallerFuture<'a, T> {
    Box::pin(async move { Ok(value) })
}

/// A loopback OpenAI-shaped provider that answers every request with a fixed
/// text completion. The default-off path is the only one that calls it.
async fn provider() -> (String, JoinHandle<Vec<Value>>) {
    provider_answering(vec!["Answered.".to_owned()]).await
}

/// Keep the listener open without consuming connections. After the daemon has
/// shut down, an empty accept queue proves there was no provider connection.
fn idle_provider() -> (String, std::net::TcpListener) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    (
        format!("http://{}", listener.local_addr().unwrap()),
        listener,
    )
}

fn assert_no_provider_connections(listener: &std::net::TcpListener) {
    let error = listener
        .accept()
        .expect_err("a refused turn must not connect to the provider");
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
}

/// A loopback OpenAI-shaped provider that answers each request with the next
/// scripted completion. The production controller issues one fresh request per
/// imagine step and one per cold-room audit, so the script is consumed in
/// order. Every request body is returned to the caller for inspection.
async fn provider_answering(replies: Vec<String>) -> (String, JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for reply in replies {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = tokio::io::BufReader::new(socket);
            let mut len = None;
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        len = Some(value.trim().parse().unwrap());
                    }
                }
            }
            let mut bytes = vec![0; len.expect("Content-Length")];
            socket.read_exact(&mut bytes).await.unwrap();
            requests.push(serde_json::from_slice(&bytes).unwrap());
            let body = format!(
                "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
                serde_json::to_string(&reply).unwrap()
            );
            let mut socket = socket.into_inner();
            use tokio::io::AsyncWriteExt;
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        requests
    });
    (base, task)
}

/// Scripted adapters carry no handles to the engine, provider tool host, or
/// daemon effects. `block_research` makes the controller wait at a cancellable
/// thinking-phase boundary for the cancellation regression.
struct ScriptedAdapters {
    block_research: bool,
    research_entered: Arc<Notify>,
}

impl DeepThinkCaller for ScriptedAdapters {
    fn depth_signals(&self, _query: &str) -> DepthSignals {
        DepthSignals {
            stakes: 0,
            complexity: 1,
        }
    }

    fn research<'a>(
        &'a self,
        _query: &'a str,
        round: u8,
    ) -> kepik_core::engine::deepthink::CallerFuture<'a, Vec<String>> {
        if self.block_research {
            let entered = self.research_entered.clone();
            Box::pin(async move {
                entered.notify_one();
                std::future::pending().await
            })
        } else {
            ready(if round == 0 {
                vec!["The fixture ledger records exactly two completed items.".into()]
            } else {
                Vec::new()
            })
        }
    }

    fn imagine<'a>(
        &'a self,
        _query: &'a str,
        _evidence: &'a [EvidenceExcerpt],
    ) -> kepik_core::engine::deepthink::CallerFuture<'a, Vec<Candidate>> {
        ready(vec![Candidate {
            id: "count-two".into(),
            claim: "The fixture ledger records exactly two completed items.".into(),
            falsification_criterion: "A source excerpt records a different count.".into(),
            depends_on: Vec::new(),
        }])
    }
}

impl ColdRoomFalsifier for ScriptedAdapters {
    fn audit<'a>(
        &'a self,
        request: ColdRoomRequest<'a>,
    ) -> kepik_core::engine::deepthink::CallerFuture<'a, AuditVerdict> {
        let digest = request.evidence[0].sha256.clone();
        ready(AuditVerdict::Supports(EvidenceQuote {
            sha256: digest,
            verbatim: "exactly two completed items".into(),
        }))
    }
}

fn install_adapters(daemon: &Daemon, block_research: bool) -> Arc<Notify> {
    let entered = Arc::new(Notify::new());
    let adapters = Arc::new(ScriptedAdapters {
        block_research,
        research_entered: entered.clone(),
    });
    daemon.install_deepthink_adapters(adapters.clone(), adapters);
    entered
}

fn telemetry_rows(state: &Path, session: &str) -> Vec<Value> {
    Journal::open_existing(state, session)
        .unwrap()
        .read_all()
        .unwrap()
        .into_iter()
        .filter(|row| row.kind().is_some_and(|kind| kind.starts_with("dt_")))
        .map(|row| Value::Object(row.fields))
        .collect()
}

#[tokio::test]
async fn enabled_chat_streams_core_telemetry_in_order_with_isolated_scratch_and_no_effects() {
    // Both adapters are scripted, so the controller does not call a provider.
    let fixture = Fixture::start(true, true, None).await;
    install_adapters(&fixture.daemon, false);
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket).await;
    ok(rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "Verify the fixture count"}),
    )
    .await);

    let mut events = Vec::new();
    loop {
        let event = next_event(&mut socket).await;
        let terminal = event.event == "turn_end";
        events.push(event);
        if terminal {
            break;
        }
    }
    let dt: Vec<_> = events
        .iter()
        .filter(|event| event.event.starts_with("dt_"))
        .collect();
    let kinds: Vec<_> = dt.iter().map(|event| event.event.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "dt_phase",
            "dt_route",
            "dt_budget",
            "dt_phase",
            "dt_scratch",
            "dt_phase",
            "dt_candidate",
            "dt_lemma",
            "dt_phase",
            "dt_budget",
            "dt_falsifier",
            "dt_probe",
            "dt_critique",
            "dt_lemma",
            "dt_phase",
            "dt_budget",
            "dt_score",
        ]
    );
    assert!(dt
        .windows(2)
        .all(|pair| pair[0].event_n.unwrap() < pair[1].event_n.unwrap()));
    assert!(dt.iter().all(|event| event.journal_n.is_none()));
    assert_eq!(
        dt.iter().filter(|event| event.event == "dt_route").count(),
        1
    );
    assert_eq!(
        dt.iter().filter(|event| event.event == "dt_phase").count(),
        5
    );
    assert!(dt
        .iter()
        .filter(|event| event.event == "dt_phase")
        .all(|event| { event.payload["effects_scope"] == "none" }));
    assert_eq!(
        dt.iter()
            .find(|event| event.event == "dt_falsifier")
            .unwrap()
            .payload["verdict"],
        "supported"
    );
    assert!(events
        .iter()
        .any(|event| event.event == "assistant_committed"));
    assert_eq!(events.last().unwrap().payload["status"], "done");
    assert!(!fixture.daemon.is_deepthink_thinking_locked(SESSION));

    let rows = telemetry_rows(fixture.state.path(), SESSION);
    assert_eq!(
        rows.len(),
        dt.len(),
        "engine rows are not re-persisted by daemon"
    );
    for (row, frame) in rows.iter().zip(&dt) {
        assert_eq!(row["kind"], frame.event);
        assert_eq!(row["n"], frame.payload["n"]);
        assert_eq!(row["run"], dt[0].payload["run"]);
        assert_eq!(row["turn_id"], dt[0].payload["turn_id"]);
    }
    let run = dt[0].payload["run"].as_str().unwrap();
    let scratch = SessionScratch::open(
        fixture.scratch.path(),
        run,
        &[fixture.workspace.as_path(), fixture.state.path()],
        ScratchLimits::default(),
    )
    .unwrap();
    let scratch_frame = dt.iter().find(|event| event.event == "dt_scratch").unwrap();
    let digest = scratch_frame.payload["digest"].as_str().unwrap();
    let bytes = scratch.get_blob(digest).unwrap();
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("exactly two completed items"));
    assert!(scratch.run_root().starts_with(fixture.scratch.path()));
    assert_eq!(
        std::fs::read_dir(fixture.scratch.path()).unwrap().count(),
        1
    );
    assert_eq!(std::fs::read_dir(&fixture.workspace).unwrap().count(), 2);
    assert!(fixture
        .effects
        .path()
        .join("workspace/evidence.txt")
        .is_file());
    assert!(
        fixture
            .daemon
            .deepthink_set_phase(SESSION, run, "research")
            .await
            .is_err(),
        "a completed run cannot be resurrected by an actor-generated phase row"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn thinking_phase_cancel_releases_lease_lock_and_scratch_run_is_kept_isolated() {
    let fixture = Fixture::start(true, true, None).await;
    let entered = install_adapters(&fixture.daemon, true);
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket).await;
    ok(rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "Wait for cancellation"}),
    )
    .await);

    timeout(DEADLINE, entered.notified())
        .await
        .expect("research caller entered");
    assert!(fixture.daemon.is_deepthink_thinking_locked(SESSION));
    let first_phase = loop {
        let event = next_event(&mut socket).await;
        if event.event == "dt_phase" && event.payload["phase"] == "research" {
            break event;
        }
    };
    assert_eq!(first_phase.payload["effects_scope"], "none");
    ok(rpc(
        &mut socket,
        "interrupt",
        json!({"session_id": SESSION, "mode": "now"}),
    )
    .await);
    let terminal = timeout(DEADLINE, async {
        loop {
            let event = next_event(&mut socket).await;
            if event.event == "turn_end" {
                break event;
            }
        }
    })
    .await
    .expect("cancelled turn terminates");
    assert_eq!(terminal.payload["status"], "cancelled");
    assert!(!fixture.daemon.is_deepthink_thinking_locked(SESSION));
    assert_eq!(std::fs::read_dir(&fixture.workspace).unwrap().count(), 2);
    let rows = telemetry_rows(fixture.state.path(), SESSION);
    assert!(rows
        .iter()
        .any(|row| row["kind"] == "dt_phase" && row["phase"] == "research"));
    let close_sheet = rows
        .iter()
        .find(|row| row["kind"] == "dt_score")
        .expect("an interrupted run still gets a terminal close sheet");
    assert_eq!(close_sheet["verdict"], "interrupted");
    assert_eq!(close_sheet["converged"], false);

    // The cancelled engine released its turn lease: a subsequent ordinary
    // engine-backed DeepThink turn may acquire it (and then be cancelled too).
    ok(rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "A new isolated run"}),
    )
    .await);
    timeout(DEADLINE, entered.notified())
        .await
        .expect("second research caller entered, proving lease cleanup");
    ok(rpc(
        &mut socket,
        "interrupt",
        json!({"session_id": SESSION, "mode": "now"}),
    )
    .await);
    timeout(DEADLINE, async {
        loop {
            if next_event(&mut socket).await.event == "turn_end" {
                break;
            }
        }
    })
    .await
    .expect("second cancelled turn terminates");
    assert_eq!(
        std::fs::read_dir(fixture.scratch.path()).unwrap().count(),
        2
    );
    let runs: Vec<_> = std::fs::read_dir(fixture.scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_ne!(
        runs[0], runs[1],
        "every run owns a unique scratch directory"
    );
    assert!(!fixture.daemon.is_deepthink_thinking_locked(SESSION));
    fixture.shutdown().await;
}

#[tokio::test]
async fn default_off_chat_emits_no_deepthink_frames() {
    // The default path is the daemon's own provider/tool loop, so this is the
    // one case that needs a loopback provider.
    let (base, provider_task) = provider().await;
    let fixture = Fixture::start(false, false, Some(base)).await;
    // Even explicitly installed adapters are inert unless the config opt-in is
    // true; the default engine/provider path is unchanged.
    install_adapters(&fixture.daemon, false);
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket).await;
    ok(rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "Default behavior"}),
    )
    .await);

    let mut events = Vec::new();
    loop {
        let event = next_event(&mut socket).await;
        let terminal = event.event == "turn_end";
        events.push(event);
        if terminal {
            break;
        }
    }
    assert!(events.iter().all(|event| !event.event.starts_with("dt_")));
    assert!(events
        .iter()
        .any(|event| event.event == "assistant_committed"));
    assert!(telemetry_rows(fixture.state.path(), SESSION).is_empty());
    assert!(!fixture.daemon.is_deepthink_thinking_locked(SESSION));
    assert_eq!(
        std::fs::read_dir(fixture.scratch.path()).unwrap().count(),
        0
    );
    fixture.shutdown().await;
    let requests = timeout(DEADLINE, provider_task)
        .await
        .expect("provider task deadline")
        .expect("provider task joined");
    assert_eq!(requests.len(), 1, "default-off chat uses the provider once");
}

#[tokio::test]
async fn controller_switch_runs_the_production_adapters_over_workspace_evidence() {
    // No scripted adapters: this exercises the daemon's own workspace
    // research/imagine caller and its fresh-request cold-room falsifier.
    let (base, provider_task) = provider_answering(vec![
        "- The fixture ledger records exactly two completed items. :: A source excerpt records a different count.".to_owned(),
        "VERDICT: supported\nQUOTE: exactly two completed items".to_owned(),
    ])
    .await;
    // The operator selects exactly one of the two workspace files. The other
    // file must never reach the provider.
    let fixture = Fixture::start_with_controller(
        true,
        true,
        Some(base),
        true,
        vec!["evidence.txt".to_owned()],
    )
    .await;
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket).await;
    ok(rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "How many items did the ledger record?"}),
    )
    .await);

    let mut events = Vec::new();
    loop {
        let event = next_event(&mut socket).await;
        let terminal = event.event == "turn_end";
        events.push(event);
        if terminal {
            break;
        }
    }
    let dt: Vec<_> = events
        .iter()
        .filter(|event| event.event.starts_with("dt_"))
        .collect();
    let kinds: Vec<_> = dt.iter().map(|event| event.event.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "dt_phase",
            "dt_route",
            "dt_budget",
            "dt_phase",
            "dt_scratch",
            "dt_phase",
            "dt_candidate",
            "dt_lemma",
            "dt_phase",
            "dt_budget",
            "dt_falsifier",
            "dt_probe",
            "dt_critique",
            "dt_lemma",
            "dt_phase",
            "dt_budget",
            "dt_score",
        ]
    );
    // The production falsifier bound its quote to the excerpt digest, so the
    // claim survives instead of being dropped as a quote mismatch.
    let falsifier = dt
        .iter()
        .find(|event| event.event == "dt_falsifier")
        .expect("a cold-room verdict");
    assert_eq!(falsifier.payload["verdict"], "supported");
    assert_eq!(falsifier.payload["quote_matched"], true);
    let score = dt.iter().find(|event| event.event == "dt_score").unwrap();
    assert_eq!(score.payload["converged"], true);
    assert_eq!(score.payload["survivors"], 1);

    // The provider saw two fresh, zero-history requests: one imagine step and
    // one cold-room audit. Neither advertised a tool.
    let requests = timeout(DEADLINE, provider_task)
        .await
        .expect("provider task deadline")
        .expect("provider task joined");
    assert_eq!(requests.len(), 2);
    let workspace = fixture.workspace.canonicalize().unwrap();
    let workspace = workspace.to_str().unwrap();
    for request in &requests {
        assert!(request
            .get("tools")
            .is_none_or(|tools| tools.as_array().unwrap().is_empty()));
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1, "the controller keeps no history");
        assert!(!messages[0]["content"].as_str().unwrap().contains(workspace));
    }
    // The selected file reached the provider...
    let bodies = serde_json::to_string(&requests).unwrap();
    assert!(
        bodies.contains("exactly two completed items"),
        "the explicitly selected evidence must reach the provider"
    );
    // ...and the unselected file did not.
    assert!(
        !bodies.contains("UNSELECTED SECRET MARKER"),
        "an unselected workspace file must never reach the provider: {bodies}"
    );
    // The selected excerpt is the only evidence material persisted into this
    // run's scratch CAS. The sibling that the operator did not select must not
    // leak into scratch, just as it must not leak into provider requests.
    let run = dt[0].payload["run"].as_str().unwrap();
    let scratch = SessionScratch::open(
        fixture.scratch.path(),
        run,
        &[fixture.workspace.as_path(), fixture.state.path()],
        ScratchLimits::default(),
    )
    .unwrap();
    let scratch_frame = dt.iter().find(|event| event.event == "dt_scratch").unwrap();
    let digest = scratch_frame.payload["digest"].as_str().unwrap();
    let scratch_text = String::from_utf8(scratch.get_blob(digest).unwrap()).unwrap();
    assert!(scratch_text.contains("exactly two completed items"));
    assert!(!scratch_text.contains("UNSELECTED SECRET MARKER"));
    assert!(!scratch_text.contains(workspace));
    assert_eq!(scratch.list_blobs().unwrap().len(), 1);

    // The workspace was read, never written, and staged effects remain unused.
    assert!(fixture.workspace.join("evidence.txt").is_file());
    assert_eq!(std::fs::read_dir(&fixture.workspace).unwrap().count(), 2);
    assert_eq!(
        std::fs::read_dir(fixture.effects.path()).unwrap().count(),
        1
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn production_controller_refuses_a_turn_without_an_evidence_selection() {
    let (base, provider) = idle_provider();
    let fixture = Fixture::start_with_controller(true, false, Some(base), true, Vec::new()).await;
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket).await;
    let response = rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "How many items did the ledger record?"}),
    )
    .await;
    fixture.assert_admission_refusal(
        response,
        "the DeepThink controller requires an explicit, non-empty list of workspace-relative evidence files",
    );
    fixture.shutdown().await;
    assert_no_provider_connections(&provider);
}

#[tokio::test]
async fn production_controller_refuses_a_different_workspace_before_provider_or_scratch() {
    let (base, provider) = idle_provider();
    let fixture = Fixture::start_with_controller(
        true,
        true,
        Some(base),
        true,
        vec!["evidence.txt".to_owned()],
    )
    .await;
    // An otherwise in-scope directory is not the exact approved workspace.
    let different = tempdir_in(&fixture.workspace).unwrap();
    let mut socket = fixture.connect().await;
    Fixture::create_in(&mut socket, different.path()).await;
    let response = rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "Check workspace admission"}),
    )
    .await;
    fixture.assert_admission_refusal(
        response,
        "DeepThink requires the session workspace to match the configured evidence workspace",
    );
    fixture.shutdown().await;
    assert_no_provider_connections(&provider);
}

/// w33 — a provider reply larger than the controller's accumulation bound is
/// refused with a fixed error instead of being truncated into a plausible
/// answer. The run ends unverified with no committed claim.
#[tokio::test]
async fn production_controller_refuses_an_oversized_provider_reply() {
    // The imagine step is the first provider call; it answers with a reply far
    // larger than the controller's 64 KiB accumulation bound.
    let oversized = "x".repeat(80 * 1024);
    let (base, provider_task) = provider_answering(vec![oversized]).await;
    let fixture = Fixture::start_with_controller(
        true,
        true,
        Some(base),
        true,
        vec!["evidence.txt".to_owned()],
    )
    .await;
    let mut socket = fixture.connect().await;
    fixture.create(&mut socket).await;
    ok(rpc(
        &mut socket,
        "chat",
        json!({"session_id": SESSION, "text": "How many items did the ledger record?"}),
    )
    .await);

    let mut events = Vec::new();
    loop {
        let event = next_event(&mut socket).await;
        let terminal = event.event == "turn_end";
        events.push(event);
        if terminal {
            break;
        }
    }
    // The run stopped without converging and with no committed answer.
    let score = events
        .iter()
        .find(|event| event.event == "dt_score")
        .expect("an oversized reply still closes the run");
    assert_eq!(score.payload["converged"], false);
    assert_eq!(score.payload["survivors"], 0);
    assert_eq!(events.last().unwrap().payload["status"], "error");
    assert!(
        !events
            .iter()
            .any(|event| event.event == "assistant_committed"),
        "an oversized reply must not produce a committed answer"
    );
    assert!(events
        .iter()
        .all(|event| !event.event.starts_with("dt_candidate")));
    // Exactly one request was made: the imagine step. The oversized reply was
    // refused before the audit could run.
    let requests = timeout(DEADLINE, provider_task)
        .await
        .expect("provider task deadline")
        .expect("provider task joined");
    assert_eq!(requests.len(), 1);
    fixture.shutdown().await;
}

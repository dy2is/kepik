//! One desktop window owns one daemon. The worker is the sole websocket
//! reader and writer, so requests never consume each other's events.
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
// A timed-out library read retains its id until the one late reply arrives.
// Only two reads can occupy slots, so a stalled disk cannot starve chat.
type Pending = BTreeMap<u64, (String, Option<Instant>)>;
const LIBRARY_SLOTS: usize = 2;
pub(super) const SLOW_LIBRARY: &str = "The search is taking too long. Try again.";
const MAX_PENDING: usize = 64;
const DISCONNECTED: &str =
    "The local daemon disconnected. Reopen the conversation to inspect the last turn.";
const INVALID: &str =
    "Invalid reply from Kepik. Check that the desktop and daemon are from the same build.";

pub enum Notice {
    Ready,
    Response {
        id: u64,
        method: String,
        result: Result<Value, String>,
    },
    Frame(Value),
    Offline(String),
}

struct Request {
    id: u64,
    method: String,
    params: Value,
}

pub struct Bridge {
    next: Cell<u64>,
    requests: mpsc::Sender<Request>,
    inbox: Option<Receiver<Notice>>,
    offline: Cell<bool>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl Bridge {
    #[cfg(test)]
    pub fn start(project: PathBuf, ctx: egui::Context) -> Self {
        Self::open(Some(project), ctx)
    }

    pub fn open(project: Option<PathBuf>, ctx: egui::Context) -> Self {
        let daemon = std::env::current_exe()
            .map(|exe| exe.with_file_name(format!("kepik-daemon{}", std::env::consts::EXE_SUFFIX)));
        Self::launch(project, ctx, daemon.map(Command::new))
    }

    fn launch(
        project: impl Into<Option<PathBuf>>,
        ctx: egui::Context,
        daemon: std::io::Result<Command>,
    ) -> Self {
        let project = project.into();
        let (requests, queue) = mpsc::channel(MAX_PENDING);
        let (notices, inbox) = sync_channel(256);
        let (stop, stopped) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("kepik-bridge".into())
            .spawn(move || {
                let ui = Desktop { notices, ctx };
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "Could not start the desktop worker.".to_owned())
                    .and_then(|runtime| {
                        runtime.block_on(supervise(daemon, project, queue, stopped, &ui))
                    });
                if let Err(message) = result {
                    let _ = ui.send(Notice::Offline(message));
                }
            })
            .ok();
        Self {
            next: Cell::new(1),
            requests,
            inbox: Some(inbox),
            offline: Cell::new(false),
            stop: Some(stop),
            worker,
        }
    }

    /// Enqueuing a request never means that the daemon accepted it. Wait for
    /// the matching Response and use turn events for actual completion.
    pub fn request(&self, method: &str, params: Value) -> Result<u64, String> {
        if self.offline.get() {
            return Err(DISCONNECTED.into());
        }
        if !params.is_object() {
            return Err("Expected RPC parameters.".into());
        }
        let id = self.next.get();
        let next = id
            .checked_add(1)
            .ok_or("Request ID limit reached. Reopen the conversation.")?;
        self.requests
            .try_send(Request {
                id,
                method: method.to_owned(),
                params,
            })
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => "Kepik is busy. This request was not sent.",
                mpsc::error::TrySendError::Closed(_) => DISCONNECTED,
            })?;
        self.next.set(next);
        Ok(id)
    }

    pub fn poll(&self) -> Option<Notice> {
        if self.offline.get() {
            return None;
        }
        let notice = match self.inbox.as_ref()?.try_recv() {
            Ok(notice) => notice,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Notice::Offline(DISCONNECTED.into()),
        };
        if matches!(notice, Notice::Offline(_)) {
            self.offline.set(true);
        }
        Some(notice)
    }

    /// During an idle handoff, let the old worker finish its bounded child
    /// drain off the render thread. The active bridge still joins on exit.
    pub fn retire(mut self) {
        self.stop_worker();
        drop(self.worker.take());
    }

    fn stop_worker(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // Release a producer waiting on a full UI queue before joining.
        self.inbox.take();
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop_worker();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Desktop {
    notices: SyncSender<Notice>,
    ctx: egui::Context,
}
impl Desktop {
    fn send(&self, notice: Notice) -> Result<(), String> {
        self.notices.send(notice).map_err(|_| DISCONNECTED)?;
        self.ctx.request_repaint();
        Ok(())
    }
}

fn configure(command: &mut Command, project: Option<&Path>, control: &str) {
    command
        .env("KEPIK_DESKTOP_PIPE", "1")
        .env("KEPIK_DAEMON_BIND", "127.0.0.1:0")
        .env("KEPIK_UI_CONTROL", control)
        .env_remove("KEPIK_EFFECTS_POSTURE")
        .env_remove("KEPIK_EFFECTS_WORKSPACE")
        .env("KEPIK_EXEC_NET", "isolated")
        .env("KEPIK_READ_ONLY_SLICE", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(path) = project {
        if crate::spaces::managed(path) {
            command.env("KEPIK_EXEC_NET", "isolated");
        }
        command
            .current_dir(path)
            .env_remove("KEPIK_DESKTOP_CHAT")
            .env("KEPIK_EFFECTS", "project")
            .env_remove("KEPIK_TOOLS");
    } else {
        // No project is represented by a null RPC field. Never resolve a
        // working directory or manufacture a path for a chat.
        command
            .env("KEPIK_DESKTOP_CHAT", "1")
            .env("KEPIK_EFFECTS", "off")
            .env("KEPIK_TOOLS", "off")
            .env("KEPIK_SUBAGENTS", "off")
            .env("KEPIK_CONTEXT_SPINE", "off");
        for key in [
            "KEPIK_DEEPTHINK",
            "KEPIK_DEEPTHINK_EFFORT",
            "KEPIK_DEEPTHINK_SCRATCH_ROOT",
            "KEPIK_DEEPTHINK_CONTROLLER",
            "KEPIK_DEEPTHINK_EVIDENCE_WORKSPACE",
            "KEPIK_DEEPTHINK_EVIDENCE_FILES",
        ] {
            command.env_remove(key);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
}

fn checked_project(path: &Path) -> Result<&str, &'static str> {
    // The path displayed for consent was already canonical. A later symlink
    // substitution must fail instead of selecting its new destination.
    let current = path
        .canonicalize()
        .map_err(|_| "Cannot open this project. Choose an accessible folder.")?;
    if current.as_os_str() != path.as_os_str() {
        return Err("The selected folder changed. Choose it again.");
    }
    path.to_str()
        .filter(|_| path.is_dir())
        .ok_or("Choose a project folder with a valid name.")
}

async fn supervise(
    daemon: std::io::Result<Command>,
    project: Option<PathBuf>,
    queue: mpsc::Receiver<Request>,
    mut stopped: oneshot::Receiver<()>,
    ui: &Desktop,
) -> Result<(), String> {
    let cwd = project.as_deref().map(checked_project).transpose()?;
    let control = uuid::Uuid::new_v4().simple().to_string();
    let mut command = daemon.map_err(|_| "Could not locate the desktop executable.")?;
    configure(&mut command, project.as_deref(), &control);
    let mut child = command
        .spawn()
        .map_err(|_| "Cannot start kepik-daemon. Install it next to kepik-desktop.")?;
    let output = child.stdout.take().ok_or("Missing daemon startup pipe.")?;
    // Child::wait closes stdin unless it is taken out explicitly. Holding
    // this write end is also what makes abrupt desktop exit drain the daemon.
    let lease = child.stdin.take().ok_or("Missing daemon lifetime pipe.")?;
    let result = tokio::select! {
        biased;
        _ = &mut stopped => Ok(()),
        _ = child.wait() => Err("Kepik stopped. Check the state directory and provider configuration.".into()),
        result = async {
            let mut socket = timeout(Duration::from_secs(20), handshake(output, cwd, &control))
                .await
                .map_err(|_| "Kepik startup timed out. Check that the daemon is up to date.")??;
            ui.send(Notice::Ready)?;
            pump(&mut socket, queue, cwd, &control, ui).await
        } => result,
    };
    // Parent EOF triggers the daemon's normal drain, which interrupts all
    // actors and lets already-started effects settle before journal close.
    drop(lease);
    if !matches!(
        timeout(Duration::from_secs(35), child.wait()).await,
        Ok(Ok(_))
    ) {
        let _ = child.kill().await;
    }
    result
}

async fn handshake(
    output: tokio::process::ChildStdout,
    cwd: Option<&str>,
    control: &str,
) -> Result<Socket, String> {
    let mut line = String::new();
    BufReader::new(output)
        .read_line(&mut line)
        .await
        .map_err(|_| INVALID)?;
    let port = line
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
        .ok_or(if cwd.is_none() {
            "Kepik could not start a chat. Check the installed daemon version."
        } else {
            "Check the daemon version and choose a folder separate from Kepik's state."
        })?;
    let endpoint = format!("ws://{}:{port}", Ipv4Addr::LOCALHOST);
    let config = WebSocketConfig {
        max_message_size: Some(32 * 1024 * 1024),
        max_frame_size: Some(32 * 1024 * 1024),
        ..Default::default()
    };
    let (mut socket, _) = connect_async_with_config(endpoint, Some(config), true)
        .await
        .map_err(|_| "Could not connect to the local daemon.")?;
    let version = probe(&mut socket, "version", json!({})).await?;
    if version["protocol"] != kepik_types::PROTOCOL
        || version["schema_version"] != kepik_types::SCHEMA_VERSION
        || !scope_matches(
            &probe(&mut socket, "capabilities", json!({})).await?,
            cwd.is_none(),
        )
    {
        return Err(INVALID.into());
    }
    if let Some(expected) = cwd {
        let report = probe(
            &mut socket,
            "settings",
            json!({
                "op":"project_scope", "cwd":expected, "control":control
            }),
        )
        .await?;
        if report["effects_workspace"] != expected {
            return Err("The selected folder changed. Choose it again.".into());
        }
    }
    Ok(socket)
}

// The desktop protocol version predates folderless chat. Check the resolved
// authority too, before sending a control token, prompt or session identifier.
async fn probe(socket: &mut Socket, method: &str, params: Value) -> Result<Value, String> {
    socket
        .send(Message::Text(
            json!({"req_id":method,"method":method,"params":params}).to_string(),
        ))
        .await
        .map_err(|_| DISCONNECTED)?;
    let Some(Ok(Message::Text(text))) = socket.next().await else {
        return Err(INVALID.into());
    };
    let mut reply: Value = serde_json::from_str(&text).map_err(|_| INVALID)?;
    if reply["req_id"] != method
        || (!reply["id"].is_null() && reply["id"] != method)
        || !reply["error"].is_null()
        || !reply["result"].is_object()
    {
        return Err(INVALID.into());
    }
    Ok(reply["result"].take())
}

fn scope_matches(report: &Value, folderless: bool) -> bool {
    if report["folderless"] != folderless {
        return false;
    }
    if folderless {
        report["effects_posture"] == "off"
            && report["tools_posture"] == "off"
            && report["enabled_tools"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && report["tools"].as_array().is_some_and(Vec::is_empty)
            && report.get("effects_workspace") == Some(&Value::Null)
            && report["effectful_tools_enabled"] == false
            && report["deepthink"]["enabled"] == false
            && report["mcp"]["enabled"] == false
            && report["mcp"]["http_servers"]
                .as_array()
                .is_some_and(Vec::is_empty)
    } else {
        report["effects_posture"] == "project"
    }
}

fn encode(mut req: Request, cwd: Option<&str>, control: &str, pending: &mut Pending) -> Message {
    let method = match req.method.as_str() {
        "sessions" => {
            req.params = json!({"op":"history"});
            "settings"
        }
        "library" | "continue_in_project" => {
            req.params["op"] = json!(req.method);
            "settings"
        }
        method => method,
    };
    if matches!(method, "new" | "settings") {
        req.params["cwd"] = json!(cwd);
    }
    if method == "settings" || (matches!(method, "new" | "recover") && cwd.is_none()) {
        req.params["control"] = json!(control);
    }
    let wait = if req.method == "settings" {
        Duration::from_secs(300) // Includes browser consent and token exchange.
    } else {
        Duration::from_secs(45)
    };
    let data = json!({"req_id":req.id,"method":method,"params":req.params});
    pending.insert(req.id, (req.method, Some(Instant::now() + wait)));
    Message::Text(data.to_string())
}

fn library_full(pending: &Pending) -> bool {
    pending
        .values()
        .filter(|(method, _)| method == "library")
        .count()
        >= LIBRARY_SLOTS
}

fn expire(
    pending: &mut Pending,
    now: Instant,
    mut send: impl FnMut(Notice) -> Result<(), String>,
) -> Result<(), String> {
    for (id, (method, deadline)) in pending {
        if deadline.is_some_and(|at| now >= at) {
            if method != "library" {
                return Err(
                    "Daemon reply timed out. Reopen the conversation to check what finished."
                        .into(),
                );
            }
            *deadline = None;
            send(Notice::Response {
                id: *id,
                method: method.clone(),
                result: Err(SLOW_LIBRARY.into()),
            })?;
        }
    }
    Ok(())
}

fn decode(text: &str, pending: &mut Pending) -> Result<Option<Notice>, String> {
    let value: Value = serde_json::from_str(text).map_err(|_| INVALID)?;
    // Tool events can carry their own numeric id. They are never RPC acks.
    if value["event"].is_string() {
        return Ok(Some(Notice::Frame(value)));
    }
    let id = value["req_id"].as_u64().ok_or(INVALID)?;
    if !value["id"].is_null() && value["id"] != id {
        return Err(INVALID.into());
    }
    let (method, deadline) = pending.remove(&id).ok_or(INVALID)?;
    let response: kepik_types::RpcResponse = serde_json::from_value(value).map_err(|_| INVALID)?;
    let result = match (response.result, response.error) {
        (Some(result), None) => Ok(result),
        (None, Some(err)) => Err(err.message),
        _ => return Err(INVALID.into()),
    };
    Ok(deadline.map(|_| Notice::Response { id, method, result }))
}

async fn pump(
    socket: &mut Socket,
    mut queue: mpsc::Receiver<Request>,
    cwd: Option<&str>,
    control: &str,
    ui: &Desktop,
) -> Result<(), String> {
    let mut pending = Pending::new();
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = timer.tick() => {
                expire(&mut pending, Instant::now(), |notice| ui.send(notice))?;
            }
            request = queue.recv(), if pending.len() < MAX_PENDING => {
                let Some(req) = request else { return Ok(()) };
                if req.method == "library" && library_full(&pending) {
                    ui.send(Notice::Response { id: req.id, method: req.method, result: Err(SLOW_LIBRARY.into()) })?;
                    continue;
                }
                let message = encode(req, cwd, control, &mut pending);
                timeout(Duration::from_secs(5), socket.send(message))
                    .await
                    .map_err(|_| DISCONNECTED)?
                    .map_err(|_| DISCONNECTED)?;
            }
            input = socket.next() => match input {
                Some(Ok(Message::Text(text))) => if let Some(notice) = decode(&text, &mut pending)? { ui.send(notice)?; },
                Some(Ok(Message::Ping(_))) => {
                    // Tungstenite queues the matching pong when it reads a ping.
                    socket.flush().await.map_err(|_| DISCONNECTED)?;
                }
                Some(Ok(Message::Pong(_))) => (),
                _ => return Err(DISCONNECTED.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod fixture;

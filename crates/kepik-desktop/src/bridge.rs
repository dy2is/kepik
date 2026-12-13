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
type Pending = BTreeMap<u64, (String, Instant)>;
const MAX_PENDING: usize = 64;
const DISCONNECTED: &str =
    "The local daemon disconnected. Reopen the project to inspect the last turn.";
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
    pub fn start(project: PathBuf, ctx: egui::Context) -> Self {
        let daemon = std::env::current_exe()
            .map(|exe| exe.with_file_name(format!("kepik-daemon{}", std::env::consts::EXE_SUFFIX)));
        Self::launch(project, ctx, daemon.map(Command::new))
    }

    fn launch(project: PathBuf, ctx: egui::Context, daemon: std::io::Result<Command>) -> Self {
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
            .ok_or("Request ID limit reached. Reopen the project.")?;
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
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // Release a producer waiting on a full UI queue before joining.
        self.inbox.take();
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

fn configure(command: &mut Command, project: &Path, control: &str) {
    command
        .current_dir(project)
        .env("KEPIK_DESKTOP_PIPE", "1")
        .env("KEPIK_DAEMON_BIND", "127.0.0.1:0")
        .env("KEPIK_UI_CONTROL", control)
        .env("KEPIK_EFFECTS", "project")
        .env_remove("KEPIK_EFFECTS_POSTURE")
        .env_remove("KEPIK_EFFECTS_WORKSPACE")
        .env("KEPIK_EXEC_NET", "isolated")
        .env("KEPIK_READ_ONLY_SLICE", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
}

async fn supervise(
    daemon: std::io::Result<Command>,
    project: PathBuf,
    queue: mpsc::Receiver<Request>,
    mut stopped: oneshot::Receiver<()>,
    ui: &Desktop,
) -> Result<(), String> {
    let project = project
        .canonicalize()
        .map_err(|_| "Cannot open this project. Choose an accessible folder.")?;
    let cwd = project
        .to_str()
        .filter(|_| project.is_dir())
        .ok_or("Choose a project folder with a valid name.")?;
    let control = uuid::Uuid::new_v4().simple().to_string();
    let mut command = daemon.map_err(|_| "Could not locate the desktop executable.")?;
    configure(&mut command, &project, &control);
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
        _ = child.wait() => Err("Kepik stopped. Check the project, state directory and provider configuration.".into()),
        result = async {
            let mut socket = timeout(Duration::from_secs(20), handshake(output))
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

async fn handshake(output: tokio::process::ChildStdout) -> Result<Socket, String> {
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
        .ok_or("Check the daemon version and choose a folder separate from Kepik's state.")?;
    let endpoint = format!("ws://{}:{port}", Ipv4Addr::LOCALHOST);
    let config = WebSocketConfig {
        max_message_size: Some(32 * 1024 * 1024),
        max_frame_size: Some(32 * 1024 * 1024),
        ..Default::default()
    };
    let (mut socket, _) = connect_async_with_config(endpoint, Some(config), true)
        .await
        .map_err(|_| "Could not connect to the local daemon.")?;
    socket
        .send(Message::Text(
            json!({"req_id":0,"method":"version"}).to_string(),
        ))
        .await
        .map_err(|_| DISCONNECTED)?;
    let Some(Ok(Message::Text(text))) = socket.next().await else {
        return Err(INVALID.into());
    };
    let version: Value = serde_json::from_str(&text).map_err(|_| INVALID)?;
    if version["req_id"] != 0
        || version["result"]["protocol"] != kepik_types::PROTOCOL
        || version["result"]["schema_version"] != kepik_types::SCHEMA_VERSION
    {
        return Err(INVALID.into());
    }
    Ok(socket)
}

fn encode(mut req: Request, cwd: &str, control: &str, pending: &mut Pending) -> Message {
    let method = if req.method == "sessions" {
        req.params = json!({"op":"history","cwd":cwd,"control":control});
        "settings"
    } else {
        &req.method
    };
    if matches!(req.method.as_str(), "new" | "settings") {
        req.params["cwd"] = json!(cwd);
    }
    let wait = if req.method == "settings" {
        req.params["control"] = json!(control);
        Duration::from_secs(300) // Includes browser consent and token exchange.
    } else {
        Duration::from_secs(45)
    };
    let data = json!({"req_id":req.id,"method":method,"params":req.params});
    pending.insert(req.id, (req.method, Instant::now() + wait));
    Message::Text(data.to_string())
}

fn decode(text: &str, pending: &mut Pending) -> Result<Notice, String> {
    let value: Value = serde_json::from_str(text).map_err(|_| INVALID)?;
    // Tool events can carry their own numeric id. They are never RPC acks.
    if value["event"].is_string() {
        return Ok(Notice::Frame(value));
    }
    let id = value["req_id"].as_u64().ok_or(INVALID)?;
    if !value["id"].is_null() && value["id"] != id {
        return Err(INVALID.into());
    }
    let (method, _) = pending.remove(&id).ok_or(INVALID)?;
    let response: kepik_types::RpcResponse = serde_json::from_value(value).map_err(|_| INVALID)?;
    let result = match (response.result, response.error) {
        (Some(result), None) => Ok(result),
        (None, Some(err)) => Err(err.message),
        _ => return Err(INVALID.into()),
    };
    Ok(Notice::Response { id, method, result })
}

async fn pump(
    socket: &mut Socket,
    mut queue: mpsc::Receiver<Request>,
    cwd: &str,
    control: &str,
    ui: &Desktop,
) -> Result<(), String> {
    let mut pending = Pending::new();
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = timer.tick() => {
                if pending.values().any(|(_, deadline)| Instant::now() >= *deadline) {
                    return Err("Daemon reply timed out. Reopen this project to check what finished.".into());
                }
            }
            request = queue.recv(), if pending.len() < MAX_PENDING => {
                let Some(req) = request else { return Ok(()) };
                let message = encode(req, cwd, control, &mut pending);
                timeout(Duration::from_secs(5), socket.send(message))
                    .await
                    .map_err(|_| DISCONNECTED)?
                    .map_err(|_| DISCONNECTED)?;
            }
            input = socket.next() => match input {
                Some(Ok(Message::Text(text))) => ui.send(decode(&text, &mut pending)?)?,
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

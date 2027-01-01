//! One desktop window owns one daemon. The worker is the sole websocket
//! reader and writer, so requests never consume each other's events.
use crate::preferences::{AccessLevel, Preferences};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{error::ProtocolError, protocol::WebSocketConfig, Error, Message},
};

type Socket<S = tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> =
    tokio_tungstenite::WebSocketStream<S>;
// A timed-out library read retains its id until the one late reply arrives.
// Only two reads can occupy slots, so a stalled disk cannot starve chat.
type Pending = BTreeMap<u64, InFlight>;
struct InFlight {
    method: String,
    deadline: Option<Instant>,
    sent: Instant,
}
const REPLY_IDLE: Duration = Duration::from_secs(45);
const MAX_HISTORY_TIME: Duration = Duration::from_secs(300);
const NO_REPLY: &str = "No reply from the engine. Reconnect to continue.";
const LIBRARY_SLOTS: usize = 2;
pub(super) const SLOW_LIBRARY: &str = "The search is taking too long. Try again.";
const MAX_PENDING: usize = 64;
pub(super) const DISCONNECTED: &str = "The local engine stopped. Reconnect to continue.";
pub(super) const INTERRUPTED: &str = "The connection to Kepik was interrupted. Try again.";
pub(super) const UNSENT: &str = "Your request was not sent during reconnection. Try again.";
/// Local event: the same daemon answers on a new socket. It is never sent by
/// the daemon and names no session, so the window attaches its own again.
pub(super) const RECONNECTED: &str = "reconnected";
/// A socket that drops more often than this is broken, not slow.
const MAX_RECONNECTS: usize = 3;
const STEADY: Duration = Duration::from_secs(60);
const INVALID: &str =
    "Invalid reply from Kepik. Check that the desktop and daemon are from the same build.";

pub enum Notice {
    Ready,
    Unsent {
        id: u64,
        method: String,
        turn: Option<String>,
    },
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

static RETIRED_WORKERS: OnceLock<Mutex<Vec<JoinHandle<()>>>> = OnceLock::new();

fn retired_workers() -> &'static Mutex<Vec<JoinHandle<()>>> {
    RETIRED_WORKERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Startup-only preferences. Managed conversations require explicit network consent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LaunchPrefs {
    pub access: AccessLevel,
    pub ask: bool,
    pub pending_mode: Option<crate::permissions::PermissionMode>,
    pub exec_net_full: Option<bool>,
    pub exec_root_machine: bool,
    pub subagents_enabled: Option<bool>,
    pub context_spine_enabled: Option<bool>,
    pub model_compaction_enabled: Option<bool>,
    pub review_enabled: Option<bool>,
}

impl LaunchPrefs {
    /// The chat setting is independent of project tools and the context spine.
    pub(super) fn model_compaction(self) -> bool {
        self.model_compaction_from(std::env::var_os(MODEL_COMPACTION).as_deref())
    }

    fn model_compaction_from(self, inherited: Option<&OsStr>) -> bool {
        self.model_compaction_enabled.unwrap_or_else(|| {
            !inherited.and_then(OsStr::to_str).is_some_and(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off"
                )
            })
        })
    }

    /// An unset preference only inherits an operator-supplied mode for
    /// explicit projects. Folderless and read-only never grant a command.
    pub(super) fn network_choice(self, project: Option<&Path>) -> Option<bool> {
        if self.access == AccessLevel::ReadOnly || project.is_none() {
            return Some(false);
        }
        self.exec_net_full
            .or_else(|| project.is_some_and(crate::spaces::managed).then_some(false))
    }

    pub fn from_prefs(prefs: &Preferences) -> Self {
        Self {
            access: prefs.effective_access(),
            ask: prefs.permission_mode == crate::permissions::PermissionMode::Ask,
            pending_mode: None,
            exec_net_full: prefs.exec_net_full,
            exec_root_machine: prefs.machine_commands(),
            subagents_enabled: prefs.subagents_enabled,
            context_spine_enabled: prefs.context_spine_enabled,
            model_compaction_enabled: prefs.model_compaction_enabled,
            review_enabled: prefs.review_enabled,
        }
    }
}

impl Bridge {
    #[cfg(test)]
    pub fn start(project: PathBuf, ctx: egui::Context) -> Self {
        Self::open(Some(project), ctx, LaunchPrefs::default())
    }

    pub fn launch_prefs(prefs: &Preferences) -> LaunchPrefs {
        LaunchPrefs::from_prefs(prefs)
    }

    pub fn open(project: Option<PathBuf>, ctx: egui::Context, prefs: LaunchPrefs) -> Self {
        Self::launch_configured(project, ctx, Self::daemon(), prefs, None)
    }

    pub(super) fn administrator(
        project: PathBuf,
        ctx: egui::Context,
        prefs: LaunchPrefs,
        sid: String,
    ) -> Self {
        Self::launch_worker(Some(project), ctx, Self::daemon(), prefs, None, Some(sid))
    }

    fn daemon() -> std::io::Result<Command> {
        std::env::current_exe().map(|exe| {
            Command::new(
                exe.with_file_name(format!("kepik-daemon{}", std::env::consts::EXE_SUFFIX)),
            )
        })
    }

    /// Retire the old connection immediately. Its bounded drain finishes on
    /// the next worker before it opens the same journal, never on the UI thread.
    pub fn relaunch(&mut self, project: Option<PathBuf>, ctx: egui::Context, prefs: LaunchPrefs) {
        self.relaunch_with(project, ctx, Self::daemon(), prefs);
    }

    fn relaunch_with(
        &mut self,
        project: Option<PathBuf>,
        ctx: egui::Context,
        daemon: std::io::Result<Command>,
        prefs: LaunchPrefs,
    ) {
        self.stop_worker();
        let prior = self.worker.take();
        *self = Self::launch_configured(project, ctx, daemon, prefs, prior);
    }

    #[allow(dead_code)]
    fn launch(
        project: impl Into<Option<PathBuf>>,
        ctx: egui::Context,
        daemon: std::io::Result<Command>,
    ) -> Self {
        Self::launch_configured(project, ctx, daemon, LaunchPrefs::default(), None)
    }

    fn launch_configured(
        project: impl Into<Option<PathBuf>>,
        ctx: egui::Context,
        daemon: std::io::Result<Command>,
        prefs: LaunchPrefs,
        prior: Option<JoinHandle<()>>,
    ) -> Self {
        Self::launch_worker(project.into(), ctx, daemon, prefs, prior, None)
    }

    fn launch_worker(
        project: Option<PathBuf>,
        ctx: egui::Context,
        daemon: std::io::Result<Command>,
        prefs: LaunchPrefs,
        prior: Option<JoinHandle<()>>,
        admin_session: Option<String>,
    ) -> Self {
        let (requests, queue) = mpsc::channel(MAX_PENDING);
        let (notices, inbox) = sync_channel(256);
        let (stop, stopped) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("kepik-bridge".into())
            .spawn(move || {
                if let Some(worker) = prior {
                    let _ = worker.join();
                }
                let ui = Desktop { notices, ctx };
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "Could not start the desktop worker.".to_owned())
                    .and_then(|runtime| {
                        if let Some(_sid) = admin_session {
                            #[cfg(windows)]
                            return runtime.block_on(admin::supervise(
                                project, _sid, prefs, queue, stopped, &ui,
                            ));
                            #[cfg(not(windows))]
                            return Err("Administrator mode requires Windows.".to_owned());
                        }
                        runtime.block_on(supervise(daemon, project, prefs, queue, stopped, &ui))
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
        self.request_via(self, method, params)
    }

    /// The window owns a single request sequence, even when a settings
    /// operation uses its own non-elevated connection.
    pub(super) fn request_via(
        &self,
        target: &Bridge,
        method: &str,
        params: Value,
    ) -> Result<u64, String> {
        if self.offline.get() || target.offline.get() {
            return Err(DISCONNECTED.into());
        }
        if !params.is_object() {
            return Err("Expected RPC parameters.".into());
        }
        let id = self.next.get();
        let next = id
            .checked_add(1)
            .ok_or("Request ID limit reached. Reopen the conversation.")?;
        target
            .requests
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
    /// drain off the render thread, while tracking it so Desktop exit still
    /// waits for every retired daemon before launching an updater.
    pub fn retire(mut self) {
        self.stop_worker();
        if let Some(handle) = self.worker.take() {
            let mut workers = retired_workers()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            workers.retain(|h| !h.is_finished());
            workers.push(handle);
        }
    }

    /// Wait for every previously retired bridge worker to finish draining its
    /// daemon process before Desktop exits or starts an installer.
    pub fn join_retired() {
        let handles = {
            let Some(lock) = RETIRED_WORKERS.get() else {
                return;
            };
            let mut workers = lock.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *workers)
        };
        for handle in handles {
            let _ = handle.join();
        }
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
        let delta = matches!(&notice, Notice::Frame(value)
            if matches!(value["event"].as_str(), Some("text" | "assistant_delta" | "thinking" | "stream_thinking")));
        self.notices.send(notice).map_err(|_| DISCONNECTED)?;
        if delta {
            // egui merges scheduled wakes and subtracts one predicted frame
            // from the delay. Keep every fragment in order in the inbox.
            let delay = if crate::design::motion::is_window_minimized(&self.ctx) {
                Duration::from_millis(150)
            } else {
                Duration::from_millis(32)
            };
            self.ctx.request_repaint_after(delay);
        } else {
            self.ctx.request_repaint();
        }
        Ok(())
    }
}

const SUBAGENTS: &str = "KEPIK_SUBAGENTS";
const MODEL_COMPACTION: &str = "KEPIK_MODEL_COMPACTION";

#[allow(dead_code, clippy::too_many_arguments)]
fn configure(
    command: &mut Command,
    project: Option<&Path>,
    control: &str,
    subagents: Option<&OsStr>,
    exec_net_inherited: Option<&OsStr>,
) {
    configure_with_scope(
        command,
        project,
        control,
        subagents,
        exec_net_inherited,
        LaunchPrefs::default(),
    )
}

fn configure_with_scope(
    command: &mut Command,
    project: Option<&Path>,
    control: &str,
    subagents: Option<&OsStr>,
    exec_net_inherited: Option<&OsStr>,
    prefs: LaunchPrefs,
) {
    let compaction = command
        .as_std()
        .get_envs()
        .find_map(|(key, value)| (key == MODEL_COMPACTION).then_some(value))
        .map_or_else(
            || prefs.model_compaction(),
            |value| prefs.model_compaction_from(value),
        );
    command.env(MODEL_COMPACTION, if compaction { "1" } else { "0" });
    // Persisted choices win. A new private workspace inherits no ambient
    // network grant, but an explicit setting works in either kind of project.
    if let Some(enabled) = prefs.subagents_enabled {
        command.env(SUBAGENTS, if enabled { "1" } else { "0" });
    } else if !command.as_std().get_envs().any(|(key, _)| key == SUBAGENTS) {
        command.env(SUBAGENTS, subagents.unwrap_or_else(|| OsStr::new("1")));
    }
    if let Some(full) = prefs.network_choice(project) {
        command.env("KEPIK_EXEC_NET", if full { "full" } else { "isolated" });
    } else if !command
        .as_std()
        .get_envs()
        .any(|(k, _)| k == "KEPIK_EXEC_NET")
    {
        command.env(
            "KEPIK_EXEC_NET",
            exec_net_inherited.unwrap_or_else(|| OsStr::new("isolated")),
        );
    }
    command
        .env("KEPIK_DESKTOP_PIPE", "1")
        .env("KEPIK_DAEMON_BIND", "127.0.0.1:0")
        .env("KEPIK_UI_CONTROL", control)
        .env_remove("KEPIK_EFFECTS_POSTURE")
        .env_remove("KEPIK_EFFECTS_WORKSPACE");
    command
        .env("KEPIK_READ_ONLY_SLICE", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(path) = project {
        command.current_dir(path).env_remove("KEPIK_DESKTOP_CHAT");
        match prefs.access {
            // Read-only level: project observation only (never the
            // folderless branch — the project binding stays attached).
            AccessLevel::ReadOnly => {
                command
                    .env("KEPIK_EFFECTS", "off")
                    .env("KEPIK_TOOLS", "read")
                    .env(SUBAGENTS, "off")
                    .env("KEPIK_READ_ONLY_SLICE", "1");
            }
            AccessLevel::Project => {
                command
                    .env("KEPIK_EFFECTS", "project")
                    .env_remove("KEPIK_TOOLS");
            }
            AccessLevel::Machine => {
                command
                    .env("KEPIK_EFFECTS", "machine")
                    .env_remove("KEPIK_TOOLS");
            }
        }
        if let Some(spine) = prefs.context_spine_enabled {
            command.env("KEPIK_CONTEXT_SPINE", if spine { "1" } else { "0" });
        }
        if cfg!(windows) && prefs.access == AccessLevel::Machine && prefs.exec_root_machine {
            command.env("KEPIK_EXEC_ROOT", "machine");
        } else {
            command.env_remove("KEPIK_EXEC_ROOT");
        }
    } else {
        // No project is represented by a null RPC field. Never resolve a
        // working directory or manufacture a path for a chat.
        command
            .env("KEPIK_DESKTOP_CHAT", "1")
            .env("KEPIK_EXEC_NET", "isolated")
            .env("KEPIK_EFFECTS", "off")
            .env("KEPIK_TOOLS", "off")
            .env("KEPIK_SUBAGENTS", "off")
            .env_remove("KEPIK_EXEC_ROOT")
            .env("KEPIK_CONTEXT_SPINE", "off");
    }
    if project.is_none() || prefs.access == AccessLevel::ReadOnly {
        command
            .env("KEPIK_REVIEW", "0")
            .env("KEPIK_MCP_STDIO", "0")
            .env_remove("KEPIK_REVIEW_MIN_DIFF_LINES");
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
    } else if let Some(review) = prefs.review_enabled {
        if review {
            command
                .env("KEPIK_REVIEW", "1")
                .env("KEPIK_REVIEW_MIN_DIFF_LINES", "25")
                .env("KEPIK_FRESH_REVIEW", "0");
        } else {
            command
                .env("KEPIK_REVIEW", "0")
                .env_remove("KEPIK_REVIEW_MIN_DIFF_LINES");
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
    prefs: LaunchPrefs,
    mut queue: mpsc::Receiver<Request>,
    mut stopped: oneshot::Receiver<()>,
    ui: &Desktop,
) -> Result<(), String> {
    let cwd = project.as_deref().map(checked_project).transpose()?;
    let control = uuid::Uuid::new_v4().simple().to_string();
    let mut command = daemon.map_err(|_| "Could not locate the desktop executable.")?;
    let subagents_inherited = std::env::var_os(SUBAGENTS);
    let exec_net_inherited = std::env::var_os("KEPIK_EXEC_NET");
    configure_with_scope(
        &mut command,
        project.as_deref(),
        &control,
        subagents_inherited.as_deref(),
        exec_net_inherited.as_deref(),
        prefs,
    );
    let mut expected = LaunchScope::configured(&command, prefs.access);
    expected.ask = prefs.ask && cwd.is_some() && prefs.access == AccessLevel::Project;
    if cwd.is_some() && prefs.access != AccessLevel::ReadOnly {
        expected.pending_mode = prefs.pending_mode;
    }
    command.kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|_| "Cannot start kepik-daemon. Install it next to kepik-desktop.")?;
    #[cfg(windows)]
    let child_job = child.id().and_then(child_job::ChildJob::attach);
    let output = child.stdout.take().ok_or("Missing daemon startup pipe.")?;
    // Child::wait closes stdin unless it is taken out explicitly. Holding
    // this write end is also what makes abrupt desktop exit drain the daemon.
    let lease = child.stdin.take().ok_or("Missing daemon lifetime pipe.")?;
    let ready = Cell::new(false);
    let result = tokio::select! {
        biased;
        _ = &mut stopped => Ok(()),
        _ = child.wait() => Err(if ready.get() {
            DISCONNECTED
        } else {
            "Kepik stopped. Check the state directory and provider configuration."
        }.into()),
        result = async {
            let (mut socket, port) = timeout(
                Duration::from_secs(20),
                handshake(output, cwd, &control, expected),
            )
                .await
                .map_err(|_| "Kepik startup timed out. Check that the daemon is up to date.")??;
            ready.set(true);
            ui.send(Notice::Ready)?;
            let mut pending = Pending::new();
            let mut drops = 0;
            loop {
                let opened = Instant::now();
                match pump(&mut socket, &mut queue, &mut pending, cwd, &control, ui, drops > 0).await {
                    // The daemon closes a socket that reads too slowly, but
                    // the turn goes on. Dropping the lease here would stop it.
                    Err(Broken::Lost) => {}
                    result => return result.map_err(String::from),
                }
                drops = if opened.elapsed() >= STEADY { 1 } else { drops + 1 };
                if drops > MAX_RECONNECTS {
                    return Err(DISCONNECTED.into());
                }
                socket = timeout(
                    Duration::from_secs(10),
                    reconnect(port, cwd, &control, expected),
                )
                    .await
                    .map_err(|_| DISCONNECTED)?
                    .map_err(|_| DISCONNECTED)?;
                let lost = settle_lost(&mut pending, ui)?;
                ui.send(Notice::Frame(json!({"event":RECONNECTED,"lost_sends":lost})))?;
            }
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
    #[cfg(windows)]
    drop(child_job);
    result
}

#[derive(Clone, Copy, Default)]
struct LaunchScope {
    access: AccessLevel,
    ask: bool,
    pending_mode: Option<crate::permissions::PermissionMode>,
    full_network: bool,
    machine_commands: bool,
}

impl LaunchScope {
    fn configured(command: &Command, access: AccessLevel) -> Self {
        let is = |name: &str, value: &str| {
            command
                .as_std()
                .get_envs()
                .any(|(key, v)| key == name && v.is_some_and(|s| s.eq_ignore_ascii_case(value)))
        };
        Self {
            access,
            ask: false,
            pending_mode: None,
            full_network: is("KEPIK_EXEC_NET", "full"),
            machine_commands: is("KEPIK_EXEC_ROOT", "machine"),
        }
    }

    fn accepts(self, report: &Value, folderless: bool) -> bool {
        if self.ask {
            // Ask is launched with a project binding, but the live daemon
            // reports the narrower staged posture of the saved preference.
            if folderless
                || self.access != AccessLevel::Project
                || report["folderless"] != false
                || report["effects_posture"] != "staged"
                || report["tools_posture"] != "staged"
                || report["sandbox"]["network"] != "isolated"
                || !report["approval_required_tools"]
                    .as_array()
                    .is_some_and(|tools| {
                        ["write", "edit"]
                            .iter()
                            .all(|name| tools.iter().any(|tool| tool == *name))
                    })
            {
                return false;
            }
        } else if !scope_matches(report, folderless, self.access) {
            return false;
        }
        let sandbox = &report["sandbox"];
        let Some(enabled) = report["enabled_tools"].as_array() else {
            return false;
        };
        let has_exec = enabled.iter().any(|t| t == "exec");
        if has_exec {
            // Older Windows daemons could report isolated networking while
            // selecting the direct host executor for every machine root.
            if self.machine_commands {
                let expected_kind = if self.full_network {
                    "windows_trusted_host"
                } else {
                    "windows_mxc"
                };
                if self.access != AccessLevel::Machine || sandbox["kind"] != expected_kind {
                    return false;
                }
            } else if sandbox["kind"] == "windows_trusted_host" {
                return false;
            }
        }
        let root = if !has_exec {
            "off"
        } else if self.machine_commands {
            "machine"
        } else {
            "project"
        };
        let network = if self.full_network {
            "full"
        } else {
            "isolated"
        };
        sandbox["network"] == network
            && sandbox["command_root"] == root
            && (!has_exec || (!self.ask && !folderless && self.access != AccessLevel::ReadOnly))
    }

    // A standard launch may legitimately offer files only. The private
    // administrator bridge promises a working host shell before it can be used.
    fn accepts_administrator(self, report: &Value) -> bool {
        self.access == AccessLevel::Machine
            && self.machine_commands
            && self.full_network
            && self.pending_mode.is_none()
            && self.accepts(report, false)
            // accepts() requires the root to be "off" whenever exec is absent.
            && report["sandbox"]["command_root"] == "machine"
    }
}

async fn handshake(
    output: tokio::process::ChildStdout,
    cwd: Option<&str>,
    control: &str,
    expected: LaunchScope,
) -> Result<(Socket, u16), String> {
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
    let socket = open_socket(port).await?;
    let socket = verify_peer(socket, cwd, control, expected, false).await?;
    Ok((socket, port))
}

async fn open_socket(port: u16) -> Result<Socket, String> {
    let endpoint = format!("ws://{}:{port}", Ipv4Addr::LOCALHOST);
    // `WebSocketConfig` is `#[non_exhaustive]` since tungstenite 0.26; the
    // builder keeps every other field at its upstream default.
    let config = WebSocketConfig::default()
        .max_message_size(Some(32 * 1024 * 1024))
        .max_frame_size(Some(32 * 1024 * 1024));
    let (socket, _) = connect_async_with_config(endpoint, Some(config), true)
        .await
        .map_err(|_| "Could not connect to the local daemon.")?;
    Ok(socket)
}

/// Open a second socket to the daemon this window started. Its live report
/// follows later permission choices, so check the launch scope and change
/// nothing.
async fn reconnect(
    port: u16,
    cwd: Option<&str>,
    control: &str,
    expected: LaunchScope,
) -> Result<Socket, String> {
    let mut socket = open_socket(port).await?;
    verify_version(&mut socket).await?;
    let launch = LaunchScope {
        ask: false,
        ..expected
    };
    let configured = probe(&mut socket, "capabilities", json!({"scope":"launch"})).await?;
    if !launch.accepts(&configured, cwd.is_none()) {
        return Err(INVALID.into());
    }
    verify_project(&mut socket, cwd, control).await?;
    Ok(socket)
}

async fn verify_version<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: &mut Socket<S>,
) -> Result<(), String> {
    let version = probe(socket, "version", json!({})).await?;
    if version["protocol"] != kepik_types::PROTOCOL
        || version["schema_version"] != kepik_types::SCHEMA_VERSION
    {
        return Err(INVALID.into());
    }
    Ok(())
}

async fn verify_project<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: &mut Socket<S>,
    cwd: Option<&str>,
    control: &str,
) -> Result<(), String> {
    let Some(expected) = cwd else { return Ok(()) };
    let report = probe(
        socket,
        "settings",
        json!({
            "op":"project_scope", "cwd":expected, "control":control
        }),
    )
    .await?;
    if report["effects_workspace"] != expected {
        return Err("The selected folder changed. Choose it again.".into());
    }
    Ok(())
}

async fn verify_peer<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    mut socket: Socket<S>,
    cwd: Option<&str>,
    control: &str,
    expected: LaunchScope,
    administrator: bool,
) -> Result<Socket<S>, String> {
    verify_version(&mut socket).await?;
    let capabilities = probe(&mut socket, "capabilities", json!({})).await?;
    let mut pending = expected.pending_mode;
    if expected.ask && cwd.is_some() && capabilities["effects_posture"] == "project" {
        pending = Some(crate::permissions::PermissionMode::Ask);
    }
    if administrator {
        if cwd.is_none() || !expected.accepts_administrator(&capabilities) {
            return Err(
                "Administrator mode requires Windows host commands for this project.".into(),
            );
        }
    } else if pending.is_some() {
        // Authenticate the requested launch scope before sending a control
        // token. The live report may still reflect the previous default.
        let launch = LaunchScope {
            ask: false,
            ..expected
        };
        let configured = probe(&mut socket, "capabilities", json!({"scope":"launch"})).await?;
        if cwd.is_none() || !launch.accepts(&configured, false) {
            return Err(INVALID.into());
        }
    } else if !expected.accepts(&capabilities, cwd.is_none()) {
        return Err(INVALID.into());
    }
    verify_project(&mut socket, cwd, control).await?;
    if let Some(mode) = pending {
        let mut change = json!({"scope":"global","mode":mode.wire_name()});
        if mode == crate::permissions::PermissionMode::Auto {
            change["allow_network_in_auto"] = json!(expected.full_network);
        }
        let ack = probe(&mut socket, "permissions", change).await?;
        if ack["scope"] != "global"
            || ack["mode"] != mode.wire_name()
            || !expected.accepts(&probe(&mut socket, "capabilities", json!({})).await?, false)
        {
            return Err(INVALID.into());
        }
    }
    Ok(socket)
}

// The desktop protocol version predates folderless chat. Check the resolved
// authority too, before sending a control token, prompt or session identifier.
async fn probe<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: &mut Socket<S>,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    socket
        .send(Message::Text(
            json!({"req_id":method,"method":method,"params":params})
                .to_string()
                .into(),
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

fn restricted_tools_match(report: &Value, folderless: bool) -> bool {
    let (Some(names), Some(tools)) = (
        report["enabled_tools"].as_array(),
        report["tools"].as_array(),
    ) else {
        return false;
    };
    let files: &[&str] = if folderless {
        &[]
    } else {
        &["read", "list_dir", "glob", "grep"]
    };
    let session: &[&str] = if report["session_tools"] == true {
        &["load_skill", "update_plan"]
    } else {
        &[]
    };
    // Older daemons omit this flag and must still match their exact list.
    // Only the paired workspace host has a clarification broker here.
    let clarification: &[&str] = match report.get("read_only_clarification") {
        None | Some(Value::Bool(false)) => &[],
        Some(Value::Bool(true)) if !folderless => &["ask"],
        _ => return false,
    };
    // Both lists must contain each expected name exactly once. A session
    // capability never grants workspace, command or network authority.
    let count = files.len() + session.len() + clarification.len();
    names.len() == count
        && tools.len() == count
        && files
            .iter()
            .chain(session)
            .chain(clarification)
            .all(|&name| {
                names.iter().any(|n| n == name)
                    && tools.iter().any(|tool| {
                        tool["name"] == name
                            && (files.contains(&name)
                                || (tool["effect"] == "read_only"
                                    && tool["available"] == true
                                    && tool["approval_required"] == false))
                    })
            })
}

fn scope_matches(report: &Value, folderless: bool, access: AccessLevel) -> bool {
    if report["folderless"] != folderless {
        return false;
    }
    if folderless || access == AccessLevel::ReadOnly {
        let posture = if folderless { "off" } else { "read" };
        report["tools_posture"] == posture
            && restricted_tools_match(report, folderless)
            && report["effects_posture"] == "off"
            && report.get("effects_workspace") == Some(&Value::Null)
            && report["effectful_tools_enabled"] == false
            && report["deepthink"]["enabled"] == false
            && report["mcp"]["enabled"] == false
            && report["mcp"]["http_servers"]
                .as_array()
                .is_some_and(Vec::is_empty)
    } else {
        report["effects_posture"] == access.effects_value()
    }
}

fn accepts_parts(method: &str) -> bool {
    matches!(method, "attach" | "subagent_thread")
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
    if accepts_parts(method) {
        req.params["reply_parts"] = json!(true);
    }
    if matches!(method, "new" | "settings") {
        req.params["cwd"] = json!(cwd);
    }
    if method == "settings" || (matches!(method, "new" | "recover") && cwd.is_none()) {
        req.params["control"] = json!(control);
    }
    let wait = if req.method == "settings" {
        Duration::from_secs(300) // Includes browser consent and token exchange.
    } else {
        REPLY_IDLE
    };
    let data = json!({"req_id":req.id,"method":method,"params":req.params});
    let sent = Instant::now();
    pending.insert(
        req.id,
        InFlight {
            method: req.method,
            deadline: Some(sent + wait),
            sent,
        },
    );
    Message::Text(data.to_string().into())
}

fn library_full(pending: &Pending) -> bool {
    pending
        .values()
        .filter(|request| request.method == "library")
        .count()
        >= LIBRARY_SLOTS
}

fn expire(
    pending: &mut Pending,
    now: Instant,
    mut send: impl FnMut(Notice) -> Result<(), String>,
) -> Result<(), String> {
    for (
        id,
        InFlight {
            method, deadline, ..
        },
    ) in pending
    {
        if deadline.is_some_and(|at| now >= at) {
            if method != "library" {
                return Err(NO_REPLY.into());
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

fn decode(
    text: &str,
    pending: &mut Pending,
    parts: &mut kepik_types::ReplyParts,
) -> Result<Option<Notice>, String> {
    decode_at(text, pending, parts, Instant::now())
}

fn decode_at(
    text: &str,
    pending: &mut Pending,
    parts: &mut kepik_types::ReplyParts,
    now: Instant,
) -> Result<Option<Notice>, String> {
    let value: Value = serde_json::from_str(text).map_err(|_| INVALID)?;
    let has_part = value["result"].get("_kepik_part").is_some();
    // Tool events can carry their own numeric id. They are never RPC acks.
    if value["event"] == RECONNECTED {
        // Only this bridge knows which socket a send used.
        return Ok(None);
    }
    if value["event"].is_string() {
        if has_part {
            return Err(INVALID.into());
        }
        return Ok(Some(Notice::Frame(value)));
    }
    let id = value["req_id"].as_u64().ok_or(INVALID)?;
    if !value["id"].is_null() && value["id"] != id {
        return Err(INVALID.into());
    }
    let request = pending.get_mut(&id).ok_or(INVALID)?;
    if has_part && (!accepts_parts(&request.method) || value["id"].is_null()) {
        return Err(INVALID.into());
    }
    if has_part && request.deadline.is_some_and(|at| now >= at) {
        return Err(NO_REPLY.into());
    }
    let mut response = kepik_types::RpcResponse::from_value(value).map_err(|_| INVALID)?;
    if !parts.push(&mut response).map_err(|_| INVALID)? {
        // Only a validated fragment extends its own request. A trickle of
        // small parts must not keep an unfinished history alive forever.
        request.deadline = Some((now + REPLY_IDLE).min(request.sent + MAX_HISTORY_TIME));
        return Ok(None);
    }
    let result = match (response.result, response.error) {
        (Some(result), None) => Ok(result),
        (None, Some(err)) => Err(err.message),
        _ => return Err(INVALID.into()),
    };
    let InFlight {
        method, deadline, ..
    } = pending.remove(&id).ok_or(INVALID)?;
    Ok(deadline.map(|_| Notice::Response { id, method, result }))
}

async fn wait_for_timeout(pending: &Pending) {
    match pending
        .values()
        .filter_map(|request| request.deadline)
        .min()
    {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Why the pump stopped. Only a lost socket is worth a new connection: a bad
/// or oversized reply would come back unchanged.
enum Broken {
    Lost,
    Fatal(String),
}

impl From<String> for Broken {
    fn from(reason: String) -> Self {
        Self::Fatal(reason)
    }
}

impl From<Broken> for String {
    fn from(broken: Broken) -> Self {
        match broken {
            Broken::Lost => DISCONNECTED.into(),
            Broken::Fatal(reason) => reason,
        }
    }
}

fn is_send(method: &str) -> bool {
    matches!(
        method,
        "chat" | "override_refusal" | "queue" | "queue_cancel"
    )
}

/// Answer the requests that were in flight on a lost socket. They may have
/// run, so none is sent again.
fn settle_lost(pending: &mut Pending, ui: &Desktop) -> Result<Vec<u64>, String> {
    let mut lost = Vec::new();
    for (
        id,
        InFlight {
            method, deadline, ..
        },
    ) in std::mem::take(pending)
    {
        // The window settles its own sends from the next snapshot, which can
        // prove what was accepted. A library read may be answered already.
        if is_send(&method) {
            lost.push(id);
        } else if deadline.is_some() {
            ui.send(Notice::Response {
                id,
                method,
                result: Err(INTERRUPTED.into()),
            })?;
        }
    }
    Ok(lost)
}

async fn pump<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: &mut Socket<S>,
    queue: &mut mpsc::Receiver<Request>,
    pending: &mut Pending,
    cwd: Option<&str>,
    control: &str,
    ui: &Desktop,
    reconnected: bool,
) -> Result<(), Broken> {
    // A new socket must never inherit bytes from a previous attachment.
    let mut parts = kepik_types::ReplyParts::default();
    let mut attached = None::<String>;
    loop {
        tokio::select! {
            _ = wait_for_timeout(pending) => {
                expire(pending, Instant::now(), |notice| ui.send(notice))?;
            }
            request = queue.recv(), if pending.len() < MAX_PENDING => {
                let Some(req) = request else { return Ok(()) };
                // Sends can queue while we verify the new socket. The window
                // requests its snapshot only after it hears about the reconnect.
                if reconnected && is_send(&req.method)
                    && !attached.as_ref().is_some_and(|sid| req.params["session_id"] == *sid)
                {
                    ui.send(Notice::Unsent {
                        id: req.id,
                        method: req.method,
                        turn: req.params["turn_id"].as_str().map(str::to_owned),
                    })?;
                    continue;
                }
                if req.method == "library" && library_full(pending) {
                    ui.send(Notice::Response { id: req.id, method: req.method, result: Err(SLOW_LIBRARY.into()) })?;
                    continue;
                }
                let message = encode(req, cwd, control, pending);
                timeout(Duration::from_secs(5), socket.send(message))
                    .await
                    .map_err(|_| Broken::Lost)?
                    .map_err(|_| Broken::Lost)?;
            }
            input = socket.next() => match input {
                Some(Ok(Message::Text(text))) => if let Some(notice) = decode(&text, pending, &mut parts)? {
                    if let Notice::Response { method, result: Ok(snapshot), .. } = &notice {
                        if method == "attach" && snapshot["attached"] == true {
                            attached = snapshot["session"]["session_id"].as_str().map(str::to_owned);
                        }
                    }
                    ui.send(notice)?;
                },
                Some(Ok(Message::Ping(_))) => {
                    // Tungstenite queues the matching pong when it reads a ping.
                    socket.flush().await.map_err(|_| Broken::Lost)?;
                }
                Some(Ok(Message::Pong(_))) => (),
                None
                | Some(Ok(Message::Close(_)))
                | Some(Err(
                    Error::Io(_)
                    | Error::ConnectionClosed
                    | Error::AlreadyClosed
                    | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake),
                )) => return Err(Broken::Lost),
                _ => return Err(Broken::Fatal(DISCONNECTED.into())),
            }
        }
    }
}

#[cfg(windows)]
mod admin;
#[cfg(windows)]
mod child_job {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::{from_ref, null, null_mut};

    type Handle = *mut c_void;
    type Bool = i32;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_SET_QUOTA: u32 = 0x0100;

    #[repr(C)]
    #[derive(Default)]
    #[allow(dead_code)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    #[allow(dead_code)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    #[allow(dead_code)]
    pub(super) struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: u32,
            info: *const c_void,
            length: u32,
        ) -> Bool;
        fn OpenProcess(access: u32, inherit_handles: Bool, pid: u32) -> Handle;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
        fn CloseHandle(object: Handle) -> Bool;
    }

    /// Owns a Windows Job Object configured with
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so the kernel terminates the
    /// daemon if `kepik-desktop` crashes or exits abruptly.
    pub(super) struct ChildJob {
        handle: Handle,
    }

    // SAFETY: A Windows Job Object handle is process-wide kernel state and may
    // be closed from whichever thread drops `supervise`'s future.
    unsafe impl Send for ChildJob {}
    unsafe impl Sync for ChildJob {}

    impl Drop for ChildJob {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is a valid handle returned by `CreateJobObjectW`.
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }

    impl ChildJob {
        /// Creates an anonymous kill-on-close Job Object.
        pub(super) fn create_kill_on_close() -> Option<Self> {
            // SAFETY: Null attributes and null name create an anonymous job object.
            let handle = unsafe { CreateJobObjectW(null_mut(), null()) };
            if handle.is_null() {
                return None;
            }
            let job = Self { handle };
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let len = u32::try_from(size_of::<JobObjectExtendedLimitInformation>()).ok()?;
            // SAFETY: `job.handle` is valid and `info` matches Win32
            // `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` for class 9.
            let ok = unsafe {
                SetInformationJobObject(
                    job.handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    from_ref(&info).cast(),
                    len,
                )
            };
            (ok != 0).then_some(job)
        }

        /// Best-effort attachment of `pid` to a kill-on-close Job Object.
        /// Never fails daemon startup if Windows refuses nested assignment.
        pub(super) fn attach(pid: u32) -> Option<Self> {
            let job = Self::create_kill_on_close()?;
            // SAFETY: Plain Win32 handle lookup for the spawned child PID.
            let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if process.is_null() {
                return None;
            }
            // SAFETY: Both `job.handle` and `process` are valid non-null kernel handles.
            let assigned = unsafe { AssignProcessToJobObject(job.handle, process) };
            // SAFETY: `process` is owned locally and no longer needed after assignment.
            unsafe {
                let _ = CloseHandle(process);
            }
            (assigned != 0).then_some(job)
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn read_only_clarification_requires_an_exact_broker_descriptor() {
        let mut report = json!({
            "enabled_tools":["read","list_dir","glob","grep"],
            "tools":[{"name":"read"},{"name":"list_dir"},{"name":"glob"},{"name":"grep"}]
        });
        assert!(restricted_tools_match(&report, false));
        report["read_only_clarification"] = json!(true);
        assert!(!restricted_tools_match(&report, false));
        let descriptor = json!({
            "name":"ask","effect":"read_only","available":true,"approval_required":false
        });
        report["tools"]
            .as_array_mut()
            .unwrap()
            .push(descriptor.clone());
        assert!(!restricted_tools_match(&report, false));
        report["enabled_tools"]
            .as_array_mut()
            .unwrap()
            .push(json!("ask"));
        assert!(restricted_tools_match(&report, false));
        for (field, invalid) in [
            ("effect", json!("process")),
            ("available", json!(false)),
            ("approval_required", json!(true)),
            ("name", json!("write")),
        ] {
            let mut changed = report.clone();
            changed["tools"][4][field] = invalid;
            assert!(!restricted_tools_match(&changed, false), "{field}");
            changed["tools"][4].as_object_mut().unwrap().remove(field);
            assert!(!restricted_tools_match(&changed, false), "missing {field}");
        }
        let mut duplicate = report.clone();
        duplicate["enabled_tools"][1] = json!("ask");
        assert!(!restricted_tools_match(&duplicate, false));
        report
            .as_object_mut()
            .unwrap()
            .remove("read_only_clarification");
        assert!(!restricted_tools_match(&report, false));
        assert!(!restricted_tools_match(
            &json!({
                "read_only_clarification":true,"enabled_tools":["ask"],"tools":[descriptor]
            }),
            true
        ));
    }

    #[test]
    fn machine_handshake_requires_the_executor_for_the_requested_network() {
        let launch = LaunchScope {
            access: AccessLevel::Machine,
            machine_commands: true,
            ..Default::default()
        };
        let mut report = json!({"folderless":false,"effects_posture":"machine",
            "enabled_tools":["exec"],"sandbox":{"network":"isolated","command_root":"machine"}});
        assert!(!launch.accepts(&report, false));
        for kind in [
            "windows_trusted_host",
            "bubblewrap",
            "unknown",
            "windows_mxc",
        ] {
            report["sandbox"]["kind"] = json!(kind);
            assert_eq!(launch.accepts(&report, false), kind == "windows_mxc");
        }
        let project = LaunchScope {
            machine_commands: false,
            ..launch
        };
        report["sandbox"]["command_root"] = json!("project");
        assert!(project.accepts(&report, false));
        report["sandbox"]["kind"] = json!("windows_trusted_host");
        assert!(!project.accepts(&report, false));
        report["sandbox"]["kind"] = Value::Null;
        assert!(project.accepts(&report, false));
    }

    #[test]
    fn administrator_requires_host_exec_even_when_standard_files_only_is_valid() {
        let scope = LaunchScope {
            access: AccessLevel::Machine,
            machine_commands: true,
            full_network: true,
            ..Default::default()
        };
        let mut report = json!({"folderless":false,"effects_posture":"machine",
            "enabled_tools":["read","write"],"sandbox":{"network":"full","command_root":"off"}});
        assert!(scope.accepts(&report, false));
        assert!(!scope.accepts_administrator(&report));
        report["sandbox"]["command_root"] = json!("machine");
        assert!(!scope.accepts_administrator(&report));
        report["enabled_tools"] = json!(["read", "write", "exec"]);
        assert!(!scope.accepts_administrator(&report));
        report["sandbox"]["kind"] = json!("windows_mxc");
        assert!(!scope.accepts_administrator(&report));
        report["sandbox"]["kind"] = json!("windows_trusted_host");
        assert!(scope.accepts_administrator(&report));
        report["sandbox"]["command_root"] = json!("project");
        assert!(!scope.accepts_administrator(&report));
        report["sandbox"]["command_root"] = json!("machine");
        report["sandbox"]["network"] = json!("isolated");
        assert!(!scope.accepts_administrator(&report));
    }

    fn test_bridge(worker_fn: impl FnOnce(oneshot::Receiver<()>) + Send + 'static) -> Bridge {
        let (requests, _queue) = mpsc::channel(1);
        let (_notices, inbox) = sync_channel(1);
        let (stop, stopped) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("kepik-bridge-test".into())
            .spawn(move || worker_fn(stopped))
            .ok();
        Bridge {
            next: Cell::new(1),
            requests,
            inbox: Some(inbox),
            offline: Cell::new(false),
            stop: Some(stop),
            worker,
        }
    }

    #[test]
    fn retire_tracks_prunes_completed_and_joins_on_exit() {
        let first_done = Arc::new(AtomicBool::new(false));
        let first_done_worker = Arc::clone(&first_done);
        let first = test_bridge(move |stopped| {
            let _ = stopped.blocking_recv();
            first_done_worker.store(true, Ordering::Release);
        });
        first.retire();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let done = first_done.load(Ordering::Acquire)
                && retired_workers()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .all(JoinHandle::is_finished);
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "first retired worker did not finish"
            );
            thread::sleep(Duration::from_millis(5));
        }

        let second_done = Arc::new(AtomicBool::new(false));
        let second_done_worker = Arc::clone(&second_done);
        let second = test_bridge(move |stopped| {
            let _ = stopped.blocking_recv();
            thread::sleep(Duration::from_millis(50));
            second_done_worker.store(true, Ordering::Release);
        });
        second.retire();

        let tracked = retired_workers()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        assert_eq!(tracked, 1, "completed retired workers should be pruned");

        Bridge::join_retired();
        assert!(second_done.load(Ordering::Acquire));
        assert!(retired_workers()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_child_job_layout_and_creation_succeed() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(
            std::mem::size_of::<child_job::JobObjectExtendedLimitInformation>(),
            144
        );
        #[cfg(target_pointer_width = "32")]
        assert_eq!(
            std::mem::size_of::<child_job::JobObjectExtendedLimitInformation>(),
            112
        );
        assert!(child_job::ChildJob::create_kill_on_close().is_some());
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod fixture;

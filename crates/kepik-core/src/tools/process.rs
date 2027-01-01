//! Supervised process execution shared by the `exec` and future `proc` tools.
//!
//! The types are intentionally usable before process execution is enabled in
//! the daemon. They make cancellation/postcondition truth explicit and prevent
//! future executors from conflating a killed process with a clean failure.

use super::capability::{Access, PathCapability, RootedDir};
use super::sandbox::{NetworkMode, SandboxConfig};
#[cfg(windows)]
use super::windows_exec::{command_for_plan, Child, ProcessTreeGuard};
use crate::cancellation::TurnCancellation;
#[cfg(not(windows))]
use crate::tools::redact::pattern_secret_probe;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
#[cfg(not(windows))]
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt};
#[cfg(not(windows))]
use tokio::process::Child;
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::time::Instant;

pub(super) const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub(super) const MAX_TIMEOUT_MS: u64 = 300_000;

fn process_timeout(requested: Option<Duration>) -> Duration {
    requested
        .unwrap_or(Duration::from_millis(DEFAULT_TIMEOUT_MS))
        .min(Duration::from_millis(MAX_TIMEOUT_MS))
}

pub(crate) const MAX_ARTIFACT_BYTES: usize = 16 * 1024 * 1024;
const MAX_MODEL_OUTPUT_CHARS: usize = 12_000;
const READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_SIGNATURE_HASH_BYTES: usize = 1024 * 1024;
const CAPTURE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const HANDLE_DIR_NAME: &str = "handles";
const SUPERVISOR_STATE_NAME: &str = "supervisor.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRun {
    pub outcome: ProcessOutcome,
    /// Monotonic elapsed times. Supervision includes pipe draining and file
    /// evidence. Planning and launch are outside the process timeout.
    pub(crate) preflight: Duration,
    pub(crate) launch: Duration,
    pub(crate) supervision: Duration,
    pub(crate) timeout: Duration,
    /// One shared excerpt budget for both streams in a foreground receipt.
    pub(crate) output_excerpt: String,
    /// Digest of the retained combined output when the excerpt omits text.
    pub(crate) output_sha256: Option<String>,
    pub(crate) supervision_failed: bool,
    pub stdout: String,
    pub stderr: String,
    pub output_path: PathBuf,
    pub output_truncated: bool,
    /// The served excerpt was length-bounded (head+marker+tail), independent
    /// of `output_truncated`, which reports an incomplete capture or artifact.
    pub excerpt_truncated: bool,
    pub benign_exit: bool,
    pub path_evidence: Vec<PathEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSignature {
    pub path: String,
    pub size: u64,
    pub modified_ns: Option<u128>,
    pub sha256: Option<String>,
    pub hash_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathEvidence {
    pub path: String,
    pub before: Option<FileSignature>,
    pub after: Option<FileSignature>,
    pub changed: Option<bool>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessHandleSnapshot {
    pub handle: String,
    pub generation: u64,
    pub status: String,
    pub pid: Option<u32>,
    pub process_group_id: Option<u32>,
    pub starttime_ticks: Option<u64>,
    pub output_path: String,
    pub exit_code: Option<i32>,
    pub cancelled: bool,
    pub timed_out: bool,
    pub postcondition: Option<Postcondition>,
    pub postcondition_reason: Option<String>,
    pub output_truncated: bool,
    pub benign_exit: bool,
    pub orphaned: bool,
    pub path_evidence: Vec<PathEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessReconciliation {
    pub handle: String,
    pub generation: u64,
    pub pid: Option<u32>,
    pub process_group_id: Option<u32>,
    pub disposition: ReconciliationDisposition,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationDisposition {
    Orphaned,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DurableSupervisorState {
    generation: u64,
    next_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessLogs {
    pub handle: String,
    pub status: String,
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug)]
struct BackgroundProcess {
    snapshot: Mutex<ProcessHandleSnapshot>,
    output: Mutex<LiveOutput>,
    cancellation: TurnCancellation,
    done: Notify,
}

#[derive(Debug, Default)]
struct LiveOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
}

#[derive(Debug, Clone)]
pub struct ProcessSupervisor {
    sandbox: SandboxConfig,
    output_dir: PathBuf,
    handle_dir: PathBuf,
    generation: u64,
    next_id: Arc<AtomicU64>,
    id_lock: Arc<Mutex<()>>,
    handles: Arc<Mutex<HashMap<String, Arc<BackgroundProcess>>>>,
    reconciled: Arc<Vec<ProcessReconciliation>>,
}

impl ProcessSupervisor {
    pub fn new(sandbox: SandboxConfig, output_dir: impl AsRef<Path>) -> io::Result<Self> {
        let output_dir = output_dir.as_ref().to_path_buf();
        fs::create_dir_all(&output_dir)?;
        let handle_dir = output_dir.join(HANDLE_DIR_NAME);
        fs::create_dir_all(&handle_dir)?;
        let state_path = output_dir.join(SUPERVISOR_STATE_NAME);
        let prior_state = read_json_if_exists::<DurableSupervisorState>(&state_path)?;
        let generation = prior_state
            .as_ref()
            .map_or(1, |state| state.generation.saturating_add(1));
        let mut next_id = prior_state.as_ref().map_or(1, |state| state.next_id.max(1));
        // Scan every durable record, not only the running ones: after a lost
        // supervisor state file, a terminal handle id must not be reused.
        if let Some(max_seen) = max_handle_numeric_id(&handle_dir)? {
            next_id = next_id.max(max_seen.saturating_add(1));
        }
        let (reconciled, reconciled_handles) = reconcile_durable_handles(&handle_dir)?;
        for record in &reconciled {
            if let Some(id) = handle_numeric_id(&record.handle) {
                next_id = next_id.max(id.saturating_add(1));
            }
        }
        persist_json_atomic(
            &state_path,
            &DurableSupervisorState {
                generation,
                next_id,
            },
        )?;
        let mut handles = HashMap::new();
        for (handle, snapshot) in reconciled_handles {
            handles.insert(
                handle,
                Arc::new(BackgroundProcess {
                    snapshot: Mutex::new(snapshot),
                    output: Mutex::new(LiveOutput::default()),
                    cancellation: TurnCancellation::default(),
                    done: Notify::new(),
                }),
            );
        }
        Ok(Self {
            sandbox,
            output_dir,
            handle_dir,
            generation,
            next_id: Arc::new(AtomicU64::new(next_id)),
            id_lock: Arc::new(Mutex::new(())),
            handles: Arc::new(Mutex::new(handles)),
            reconciled: Arc::new(reconciled),
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn reconciliation_report(&self) -> &[ProcessReconciliation] {
        self.reconciled.as_slice()
    }

    pub fn sandbox(&self) -> &SandboxConfig {
        &self.sandbox
    }

    pub fn effective_network(&self, requested: bool) -> NetworkMode {
        match self.sandbox.default_network() {
            NetworkMode::Full => NetworkMode::Full,
            NetworkMode::Allow if requested => NetworkMode::Allow,
            NetworkMode::Isolated if requested => NetworkMode::Allow,
            _ => NetworkMode::Isolated,
        }
    }

    pub fn spawn_shell(
        &self,
        command: &str,
        timeout: Option<Duration>,
        network: NetworkMode,
    ) -> io::Result<ProcessHandleSnapshot> {
        self.spawn_shell_with_paths(command, timeout, network, &[])
    }

    pub fn spawn_shell_with_paths(
        &self,
        command: &str,
        timeout: Option<Duration>,
        network: NetworkMode,
        cited_paths: &[String],
    ) -> io::Result<ProcessHandleSnapshot> {
        let plan = self.sandbox.plan_exec(command, network)?;
        let outputs = CitedOutputs::for_command(
            self.sandbox.workspace(),
            cited_paths,
            #[cfg(windows)]
            plan.output_scope(),
        )?;
        let output_id = self.reserve_handle_id()?;
        let handle = format!("proc-{output_id}");
        let output_path = self.output_dir.join(format!("{handle}.log"));
        fs::write(&output_path, [])?;
        let supervised = self.supervise(
            command_for_plan(&plan)?,
            handle.clone(),
            output_path,
            outputs,
        )?;
        let process = supervised.process.clone();
        let initial = process.snapshot();
        self.handles
            .lock()
            .expect("process handle lock poisoned")
            .insert(handle, process.clone());
        let command = command.to_owned();
        tokio::spawn(async move {
            supervised
                .wait(&command, process_timeout(timeout), &process.cancellation)
                .await;
        });
        Ok(initial)
    }

    /// The caller can still report "not started" for errors before spawn. Once
    /// a child exists, even a failed setup may have changed the workspace.
    fn supervise(
        &self,
        (mut child, guard): (Child, ProcessTreeGuard),
        handle: String,
        output_path: PathBuf,
        outputs: CitedOutputs,
    ) -> io::Result<SupervisedCommand> {
        let handle_record = self.handle_record_path(&handle);
        let pid = child.id();
        let running = ProcessHandleSnapshot {
            handle,
            generation: self.generation,
            status: "running".into(),
            pid,
            process_group_id: pid,
            starttime_ticks: pid.and_then(process_starttime_ticks),
            output_path: output_path.to_string_lossy().into_owned(),
            exit_code: None,
            cancelled: false,
            timed_out: false,
            postcondition: None,
            postcondition_reason: None,
            output_truncated: false,
            benign_exit: false,
            orphaned: false,
            path_evidence: outputs.initial(),
        };
        // Do not publish a handle before its initial record is durable.
        let setup = child
            .stdout
            .take()
            .zip(child.stderr.take())
            .ok_or_else(|| io::Error::other("missing stdout or stderr pipe"))
            .and_then(|pipes| {
                persist_handle_snapshot(&handle_record, &running).map_err(|error| {
                    io::Error::other(format!("initial handle record unavailable: {error}"))
                })?;
                Ok(pipes)
            });
        let (stdout, stderr) = setup.map_err(|error| {
            guard.terminate_sync();
            let _ = child.start_kill();
            supervision_setup_error(error)
        })?;
        let process = Arc::new(BackgroundProcess {
            snapshot: Mutex::new(running),
            output: Mutex::new(LiveOutput::default()),
            cancellation: TurnCancellation::default(),
            done: Notify::new(),
        });
        Ok(SupervisedCommand {
            child,
            guard,
            stdout_task: tokio::spawn(capture_stream_live(stdout, process.clone(), true)),
            stderr_task: tokio::spawn(capture_stream_live(stderr, process.clone(), false)),
            process,
            outputs,
            handle_record,
            output_path,
        })
    }

    pub fn status(&self, handle: &str) -> io::Result<ProcessHandleSnapshot> {
        Ok(self.lookup(handle)?.snapshot())
    }

    pub fn logs(&self, handle: &str, max_chars: usize) -> io::Result<ProcessLogs> {
        let process = self.lookup(handle)?;
        let snapshot = process.snapshot();
        // Pointer closure for background logs too: only advertise the artifact
        // once it exists on disk (it is written when the process terminates).
        let artifact_path = Path::new(&snapshot.output_path);
        let spill =
            (snapshot.status != "running" && artifact_path.is_file()).then_some(SpillPointer {
                path: artifact_path,
                artifact_capped: snapshot.output_truncated,
            });
        let live = render_live_output(&process);
        // Reconciled handles have no in-memory stream; their durable artifact is
        // the only truthful source of output. Fall back to it once terminal.
        // The fallback is a model/TUI view, so it is served through the shared
        // redacted artifact API: raw bytes stay on disk, reachable only through
        // an explicitly audited call. The live stream is redacted once at the
        // runtime serving boundary.
        let source = if live.is_empty() && snapshot.status != "running" {
            String::from_utf8_lossy(&super::redact::redacted_artifact_view(artifact_path)?)
                .into_owned()
        } else {
            live
        };
        let max_chars = max_chars.max(1);
        let truncated = snapshot.output_truncated || source.chars().count() > max_chars;
        let text = bounded_excerpt_with_limit(&source, max_chars, spill.as_ref());
        Ok(ProcessLogs {
            handle: snapshot.handle,
            status: snapshot.status,
            text,
            truncated,
        })
    }

    pub async fn kill(&self, handle: &str) -> io::Result<ProcessHandleSnapshot> {
        let process = self.lookup(handle)?;
        process.cancellation.cancel();
        loop {
            let notified = process.done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let snapshot = process.snapshot();
            if snapshot.status != "running" {
                return Ok(snapshot);
            }
            notified.await;
        }
    }

    pub async fn shutdown(&self) {
        let processes = self
            .handles
            .lock()
            .expect("process handle lock poisoned")
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for process in &processes {
            process.cancellation.cancel();
        }
        for process in processes {
            loop {
                let notified = process.done.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if process.snapshot().status != "running" {
                    break;
                }
                notified.await;
            }
        }
    }

    fn lookup(&self, handle: &str) -> io::Result<Arc<BackgroundProcess>> {
        self.handles
            .lock()
            .expect("process handle lock poisoned")
            .get(handle)
            .cloned()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("unknown process handle '{handle}'"),
                )
            })
    }

    fn reserve_handle_id(&self) -> io::Result<u64> {
        let _guard = self.id_lock.lock().expect("process id lock poisoned");
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        persist_json_atomic(
            &self.output_dir.join(SUPERVISOR_STATE_NAME),
            &DurableSupervisorState {
                generation: self.generation,
                next_id: self.next_id.load(Ordering::Relaxed),
            },
        )?;
        Ok(id)
    }

    fn handle_record_path(&self, handle: &str) -> PathBuf {
        self.handle_dir.join(format!("{handle}.json"))
    }

    pub async fn run_shell(
        &self,
        command: &str,
        timeout: Option<Duration>,
        network: NetworkMode,
        cancellation: &TurnCancellation,
    ) -> io::Result<ProcessRun> {
        self.run_shell_with_paths(command, timeout, network, cancellation, &[])
            .await
    }

    pub async fn run_shell_with_paths(
        &self,
        command: &str,
        timeout: Option<Duration>,
        network: NetworkMode,
        cancellation: &TurnCancellation,
        cited_paths: &[String],
    ) -> io::Result<ProcessRun> {
        if cancellation.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "process was cancelled before spawn",
            ));
        }
        let started = Instant::now();
        #[cfg(not(windows))]
        let plan = self.sandbox.plan_exec(command, network)?;
        #[cfg(windows)]
        let plan = {
            // The Windows preflight walks the project. Keep the Tokio reactor free.
            let sandbox = self.sandbox.clone();
            let command = command.to_owned();
            let plan = tokio::task::spawn_blocking(move || sandbox.plan_exec(&command, network))
                .await
                .map_err(io::Error::other)??;
            if cancellation.is_cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "process was cancelled during preflight",
                ));
            }
            plan
        };
        let outputs = CitedOutputs::for_command(
            self.sandbox.workspace(),
            cited_paths,
            #[cfg(windows)]
            plan.output_scope(),
        )?;
        let output_id = self.reserve_handle_id()?;
        let output_path = self.output_dir.join(format!("process-{output_id}.log"));
        let launching = Instant::now();
        let supervised = self.supervise(
            command_for_plan(&plan)?,
            format!("process-{output_id}"),
            output_path.clone(),
            outputs,
        )?;
        let timeout = process_timeout(timeout);
        let supervising = Instant::now();
        let CompletedCommand {
            outcome,
            supervision_failed,
            stdout_text,
            stderr_text,
            output,
            output_truncated,
            path_evidence,
        } = supervised.wait(command, timeout, cancellation).await;
        let supervision = supervising.elapsed();
        // Redact before selecting excerpts. Splitting first can cut a
        // protected span in half, and changes the offsets of later pages.
        let excerpt_truncated = output.chars().count() > MAX_MODEL_OUTPUT_CHARS;
        let output_sha256 = (excerpt_truncated && outcome.output_path.is_some())
            .then(|| format!("{:x}", Sha256::digest(output.as_bytes())));
        let output = if excerpt_truncated {
            super::redact::redact_tool_text(&output).0
        } else {
            output
        };
        let spill = outcome.output_path.as_ref().map(|_| SpillPointer {
            path: output_path.as_path(),
            artifact_capped: output_truncated,
        });
        Ok(ProcessRun {
            preflight: launching.duration_since(started),
            launch: supervising.duration_since(launching),
            supervision,
            timeout,
            benign_exit: outcome.benign_exit,
            outcome,
            output_sha256,
            supervision_failed,
            output_excerpt: bounded_excerpt_with_limit(
                &output,
                MAX_MODEL_OUTPUT_CHARS,
                spill.as_ref(),
            ),
            stdout: bounded_excerpt_with_limit(
                &stdout_text,
                MAX_MODEL_OUTPUT_CHARS,
                spill.as_ref(),
            ),
            stderr: bounded_excerpt_with_limit(
                &stderr_text,
                MAX_MODEL_OUTPUT_CHARS,
                spill.as_ref(),
            ),
            output_path,
            output_truncated,
            excerpt_truncated,
            path_evidence,
        })
    }
}

impl BackgroundProcess {
    fn snapshot(&self) -> ProcessHandleSnapshot {
        self.snapshot
            .lock()
            .expect("process snapshot lock poisoned")
            .clone()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("process started but supervision failed: {0}")]
struct SupervisionSetupError(#[source] io::Error);

/// Keep failures after spawn distinct from errors that prevented launch.
pub(super) fn supervision_setup_error(error: io::Error) -> io::Error {
    io::Error::other(SupervisionSetupError(error))
}

pub(super) fn started_before_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<SupervisionSetupError>())
}

struct SupervisedCommand {
    child: Child,
    guard: ProcessTreeGuard,
    stdout_task: tokio::task::JoinHandle<io::Result<()>>,
    stderr_task: tokio::task::JoinHandle<io::Result<()>>,
    process: Arc<BackgroundProcess>,
    outputs: CitedOutputs,
    handle_record: PathBuf,
    output_path: PathBuf,
}

struct CompletedCommand {
    outcome: ProcessOutcome,
    supervision_failed: bool,
    stdout_text: String,
    stderr_text: String,
    output: String,
    output_truncated: bool,
    path_evidence: Vec<PathEvidence>,
}

impl SupervisedCommand {
    /// Foreground and background commands share one terminal path. I/O errors
    /// after launch are evidence gaps, never evidence that nothing happened.
    async fn wait(
        mut self,
        command: &str,
        timeout: Duration,
        cancellation: &TurnCancellation,
    ) -> CompletedCommand {
        let wait = wait_for_child(&mut self.child, &self.guard, timeout, cancellation).await;
        if matches!(
            &wait,
            Err(_) | Ok(WaitResult::Cancelled { status: Err(_), .. })
        ) {
            self.guard.terminate_sync();
            let _ = self.child.start_kill();
        }
        let capture = finish_capture_tasks(self.stdout_task, self.stderr_task, &self.guard).await;
        let (stdout_text, stderr_text, mut output_truncated) = {
            let live = self
                .process
                .output
                .lock()
                .expect("process output lock poisoned");
            (
                console_text(&live.stdout, cfg!(windows)),
                console_text(&live.stderr, cfg!(windows)),
                live.truncated,
            )
        };
        let output = format_capture(&stdout_text, &stderr_text);
        let path_evidence = self.outputs.finish();
        let wait_exited = matches!(&wait, Ok(WaitResult::Exited(_)));
        let mut supervision_failed = matches!(
            &wait,
            Err(_) | Ok(WaitResult::Cancelled { status: Err(_), .. })
        );
        let mut outcome = ProcessOutcome::from_wait(wait, command, &stderr_text, &path_evidence);
        match capture {
            CaptureOutcome::Drained => {}
            CaptureOutcome::DetachedPipesOpen if wait_exited => {
                // Main process exited cleanly with a known OS exit code and we
                // already drained its output for CAPTURE_DRAIN_TIMEOUT. A
                // detached background helper (e.g. `adb fork-server`, Gradle
                // daemon) holding inherited pipe handles open is not a
                // supervision failure and must not downgrade a clean exit.
            }
            CaptureOutcome::DetachedPipesOpen => {
                supervision_failed = true;
                output_truncated = true;
                outcome.record_failure(
                    "process output may be incomplete: output pipes did not drain after process exit"
                        .into(),
                );
            }
            CaptureOutcome::Failed(error) => {
                supervision_failed = true;
                output_truncated = true;
                outcome.record_failure(format!("process output may be incomplete: {error}"));
            }
        }
        match tokio::fs::write(&self.output_path, output.as_bytes()).await {
            Ok(()) => outcome.output_path = Some(self.output_path.to_string_lossy().into_owned()),
            Err(error) => {
                output_truncated = true;
                supervision_failed = true;
                outcome.record_failure(format!("process output artifact unavailable: {error}"));
            }
        }
        let mut snapshot = self.process.snapshot();
        snapshot.path_evidence = path_evidence.clone();
        snapshot.output_truncated = output_truncated;
        snapshot.complete(&outcome);
        if let Err(error) = persist_handle_snapshot(&self.handle_record, &snapshot) {
            supervision_failed = true;
            outcome.record_failure(format!("terminal process record unavailable: {error}"));
            snapshot.complete(&outcome);
        }
        *self
            .process
            .snapshot
            .lock()
            .expect("process snapshot lock poisoned") = snapshot;
        self.process.done.notify_waiters();
        CompletedCommand {
            outcome,
            supervision_failed,
            stdout_text,
            stderr_text,
            output,
            output_truncated,
            path_evidence,
        }
    }
}

impl ProcessHandleSnapshot {
    fn complete(&mut self, outcome: &ProcessOutcome) {
        self.status = outcome.classify_status().to_owned();
        self.exit_code = outcome.exit_code;
        self.cancelled = outcome.cancelled;
        self.timed_out = outcome.timed_out;
        self.benign_exit = outcome.benign_exit;
        self.postcondition = Some(outcome.postcondition);
        self.postcondition_reason
            .clone_from(&outcome.postcondition_reason);
        self.output_path = outcome.output_path.clone().unwrap_or_default();
    }
}

#[derive(Debug)]
enum WaitResult {
    Exited(std::process::ExitStatus),
    Cancelled {
        status: io::Result<std::process::ExitStatus>,
        timed_out: bool,
    },
}

#[cfg(not(windows))]
struct ProcessTreeGuard {
    #[cfg(unix)]
    pid: Option<u32>,
}

#[cfg(not(windows))]
impl ProcessTreeGuard {
    fn terminate_sync(&self) {
        #[cfg(unix)]
        kill_process_group_sync(self.pid);
    }

    async fn terminate(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            terminate_process_group_pid(self.pid).await
        }
        #[cfg(not(any(unix, windows)))]
        {
            Ok(())
        }
    }
}

async fn wait_for_child(
    child: &mut Child,
    guard: &ProcessTreeGuard,
    timeout: Duration,
    cancellation: &TurnCancellation,
) -> io::Result<WaitResult> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(WaitResult::Exited(status));
        }
        if cancellation.is_cancelled() || Instant::now() >= deadline {
            let timed_out = !cancellation.is_cancelled();
            let status = match guard.terminate().await {
                Ok(()) => child.wait().await,
                Err(error) => Err(error),
            };
            return Ok(WaitResult::Cancelled { status, timed_out });
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(20)) => {},
            _ = cancellation.now_cancelled() => {},
        }
    }
}

#[cfg(unix)]
fn kill_process_group_sync(pid: Option<u32>) {
    if let Some(pid) = pid {
        // SAFETY: `kill` takes only integer arguments, and `pid` is the value
        // from `Child::id()` of a child spawned with `process_group(0)`, so
        // `-pid` names that child's own group and no unrelated group; an
        // already-reaped group yields ESRCH, which is ignored here.
        let _ = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    }
}

pub(crate) async fn terminate_process_group_pid(pid: Option<u32>) -> io::Result<()> {
    #[cfg(unix)]
    {
        if let Some(pid) = pid {
            // The child is put in its own process group before exec. Killing
            // the negative pid prevents shell-created descendants surviving a
            // cancellation and becoming invisible orphaned effects.
            // SAFETY: `pid` is the value from `Child::id()` of a child spawned
            // with `process_group(0)`, so `-pid` addresses only that child's
            // group; a vanished group yields ESRCH, which is tolerated below.
            let result = unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
            if result != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                return Err(io::Error::last_os_error());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            // SAFETY: same invariant as the SIGTERM above: `-pid` is the
            // child's own process group and ESRCH is tolerated.
            let result = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            if result != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                return Err(io::Error::last_os_error());
            }
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
    Ok(())
}

enum CaptureOutcome {
    Drained,
    DetachedPipesOpen,
    Failed(io::Error),
}

async fn finish_capture_tasks(
    mut stdout_task: tokio::task::JoinHandle<io::Result<()>>,
    mut stderr_task: tokio::task::JoinHandle<io::Result<()>>,
    guard: &ProcessTreeGuard,
) -> CaptureOutcome {
    // Drain both streams against one deadline. Their buffers survive a task
    // error so an error in one stream doesn't discard the other's diagnostics.
    let drained = tokio::time::timeout(CAPTURE_DRAIN_TIMEOUT, async {
        tokio::join!(&mut stdout_task, &mut stderr_task)
    })
    .await;
    let Ok((stdout, stderr)) = drained else {
        stdout_task.abort();
        stderr_task.abort();
        let _ = guard.terminate().await;
        return CaptureOutcome::DetachedPipesOpen;
    };
    for (name, result) in [("stdout", stdout), ("stderr", stderr)] {
        let outcome = result
            .map_err(io::Error::other)
            .and_then(|r| r)
            .map_err(|error| io::Error::other(format!("{name} capture failed: {error}")));
        if let Err(error) = outcome {
            return CaptureOutcome::Failed(error);
        }
    }
    CaptureOutcome::Drained
}

#[cfg(not(windows))]
fn command_for_plan(plan: &super::sandbox::SandboxPlan) -> io::Result<(Child, ProcessTreeGuard)> {
    let mut command = Command::new(&plan.program);
    configure_sandboxed_command(&mut command, plan);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = command.spawn()?;
    #[cfg(unix)]
    {
        let pid = child.id();
        Ok((child, ProcessTreeGuard { pid }))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok((child, ProcessTreeGuard {}))
    }
}

/// The shared process configuration used by every sandboxed child: args, cwd,
/// the single environment allowlist, and its own process group. The worker
/// module reuses this so it cannot drift from the `exec`/`proc` environment
/// policy.
pub(crate) fn configure_sandboxed_command(
    command: &mut Command,
    plan: &super::sandbox::SandboxPlan,
) {
    command.args(&plan.args);
    command.current_dir(&plan.cwd);
    command.env_clear();
    #[cfg(not(windows))]
    for (key, value) in scrub_environment(plan, env::vars()) {
        command.env(key, value);
    }
    #[cfg(windows)]
    {
        // Windows command execution routes exclusively through `windows_exec.rs`
        // (either MXC ProcessContainer or TrustedHost PowerShell).
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        command.process_group(0);
    }
}

/// CAP-03 (py_env_unscrubbed_vs_exec): the SINGLE shared environment policy
/// for every process-like tool child. `exec`/`proc` spawn through
/// `command_for_plan` (env_clear + this allowlist); the future `py` port MUST
/// route through the same constructor — an inherited-env spawn is the defect
/// the Python oracle still has (kern/syscalls.py:2040 vs :1372-1402).
#[cfg(not(windows))]
fn scrub_environment(
    plan: &super::sandbox::SandboxPlan,
    source: impl IntoIterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    const ALLOWLIST: &[&str] = &[
        "PATH",
        "HOME",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM",
        "TMPDIR",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "KEPIK_DT_SESSION",
        "KEPIK_DT_WORKSPACE",
    ];
    let source: HashMap<String, String> = source.into_iter().collect();
    ALLOWLIST
        .iter()
        .filter_map(|key| {
            let value = source.get(*key)?;
            if value.is_empty() || pattern_secret_probe(value) || denied_env_key(key) {
                return None;
            }
            Some(((*key).into(), value.clone()))
        })
        .chain(std::iter::once((
            "KEPIK_HOME".into(),
            plan.kepik_home.to_string_lossy().into_owned(),
        )))
        .collect()
}

#[cfg(not(windows))]
fn denied_env_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    key == "GITHUB_TOKEN"
        || key == "GH_TOKEN"
        || key == "SSH_AUTH_SOCK"
        || key.ends_with("_TOKEN")
        || key.ends_with("_SECRET")
        || key.ends_with("_KEY")
}

/// Keep each validated root and its suffix together for both observations.
/// A display path in a receipt never grants authority for a later open.
struct CitedFile {
    root: Arc<RootedDir>,
    relative: String,
    evidence: PathEvidence,
}

struct CitedOutputs {
    files: Vec<CitedFile>,
}

impl CitedOutputs {
    #[cfg(test)]
    fn observe(root: &Path, paths: &[String]) -> io::Result<Self> {
        Self::for_command(
            root,
            paths,
            #[cfg(windows)]
            None,
        )
    }

    fn for_command(
        workspace: &Path,
        paths: &[String],
        #[cfg(windows)] scope: Option<super::windows_exec::OutputScope<'_>>,
    ) -> io::Result<Self> {
        let project = PathCapability::workspace(workspace, Access::Read)?;
        let mut roots = HashMap::new();
        let mut files = Vec::<CitedFile>::new();
        for (index, path) in paths.iter().enumerate() {
            let invalid = |e: io::Error| {
                io::Error::new(
                    e.kind(),
                    format!(
                        "invalid cited_paths entry at index {index}: {e}. \
                         Cite only files expected to change in writable folders. \
                         Omit cited_paths for read-only checks. The command's access limits still apply."
                    ),
                )
            };
            if path.trim().is_empty() {
                return Err(invalid(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cited path must be non-empty",
                )));
            }
            let project_target = || {
                project
                    .evidence_relative(path)
                    .map(|name| (project.root.clone(), name))
            };
            #[cfg(windows)]
            let target = match &scope {
                Some(scope) => scope.resolve(&project, path),
                None => project_target(),
            };
            #[cfg(not(windows))]
            let target = project_target();
            let (base, relative) = target.map_err(invalid)?;
            let root = match roots.entry(base) {
                std::collections::hash_map::Entry::Occupied(entry) => Arc::clone(entry.get()),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let root = Arc::new(RootedDir::new(entry.key().clone()).map_err(invalid)?);
                    entry.insert(root.clone());
                    root
                }
            };
            let display = root
                .root_path()
                .join(&relative)
                .to_string_lossy()
                .into_owned();
            if files.iter().any(|file| file.evidence.path == display) {
                continue;
            }
            let before = capture_signature(&root, &relative, &display).map_err(invalid)?;
            files.push(CitedFile {
                root,
                relative,
                evidence: PathEvidence {
                    path: display,
                    before,
                    after: None,
                    changed: None,
                    error: None,
                },
            });
        }
        Ok(Self { files })
    }

    fn initial(&self) -> Vec<PathEvidence> {
        self.files
            .iter()
            .map(|file| file.evidence.clone())
            .collect()
    }

    fn finish(self) -> Vec<PathEvidence> {
        self.files
            .into_iter()
            .map(
                |CitedFile {
                     root,
                     relative,
                     mut evidence,
                 }| {
                    // Validate every component again. New parents may have appeared,
                    // and existing ones may have changed while the command ran.
                    match capture_signature(&root, &relative, &evidence.path) {
                        Ok(after) => {
                            evidence.changed = Some(evidence.before != after);
                            evidence.after = after;
                        }
                        Err(error) => evidence.error = Some(error.to_string()),
                    }
                    evidence
                },
            )
            .collect()
    }
}

fn capture_signature(
    root: &RootedDir,
    relative: &str,
    display: &str,
) -> io::Result<Option<FileSignature>> {
    let Some(mut file) = root.open_evidence_file(relative)? else {
        return Ok(None);
    };
    let metadata = file.metadata()?;
    #[cfg(windows)]
    super::windows_exec::check_single_link(&file)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "declared output must have a single link",
            ));
        }
    }
    let mut bytes = Vec::new();
    use std::io::Read;
    file.by_ref()
        .take((MAX_SIGNATURE_HASH_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let hash_truncated = bytes.len() > MAX_SIGNATURE_HASH_BYTES;
    bytes.truncate(MAX_SIGNATURE_HASH_BYTES);
    let mut digest = Sha256::new();
    digest.update(&bytes);
    Ok(Some(FileSignature {
        path: display.to_owned(),
        size: metadata.len(),
        modified_ns: modified_ns(&metadata),
        sha256: Some(format!("sha256:{:x}", digest.finalize())),
        hash_truncated,
    }))
}

fn modified_ns(metadata: &fs::Metadata) -> Option<u128> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
}

/// Classify the postcondition of a process that exited on its own.
///
/// A bare exit status proves nothing about external effects, so this never
/// returns `Landed` from an exit code alone. `Landed` requires every cited path
/// probe to be complete (a `before`/`after` pair was captured for each) and at
/// least one to observe a change. A clean exit with an empty probe set, a probe
/// error, or a complete-but-unchanged probe set is `Uncertain`: a command can
/// mutate sockets, processes, or uncited files, and the model-supplied cited set
/// cannot establish that no other effect occurred.
fn classify_completed_postcondition(evidence: &[PathEvidence]) -> (Postcondition, Option<String>) {
    if evidence.is_empty() {
        return (
            Postcondition::Unknown,
            Some(kepik_types::command::COMPLETED_WITHOUT_PROBES.into()),
        );
    }
    if let Some(item) = evidence.iter().find(|item| item.error.is_some()) {
        return (
            Postcondition::Unknown,
            Some(format!(
                "cited path '{}' could not be probed: {}",
                item.path,
                item.error.as_ref().expect("checked error")
            )),
        );
    }
    if evidence.iter().all(|item| item.changed == Some(true)) {
        return (
            Postcondition::Landed,
            Some(
                "every cited path probe completed and confirmed a change; effects outside the cited paths were not observed"
                    .into(),
            ),
        );
    }
    if evidence.iter().any(|item| item.changed == Some(false)) {
        return (
            Postcondition::Unknown,
            Some(
                "not every cited path probe confirmed a change. Other files were not checked."
                    .into(),
            ),
        );
    }
    (
        Postcondition::Unknown,
        Some("cited path probes are incomplete".into()),
    )
}

/// Classify the postcondition of a process that was cancelled or timed out.
///
/// Cancellation is a control-plane fact, not evidence of the absence of
/// effects, so an empty or erroring probe set is still `Unknown`. An unchanged
/// complete probe set is `NotLanded` only because the process was stopped
/// before the probed path could change; it still says nothing about uncited
/// effects.
fn classify_cancelled_postcondition(evidence: &[PathEvidence]) -> (Postcondition, Option<String>) {
    if evidence.is_empty() {
        return (
            Postcondition::Unknown,
            Some(kepik_types::command::STOP_WITHOUT_PROBES.into()),
        );
    }
    if let Some(item) = evidence.iter().find(|item| item.error.is_some()) {
        return (
            Postcondition::Unknown,
            Some(format!(
                "cited path '{}' could not be probed: {}",
                item.path,
                item.error.as_ref().expect("checked error")
            )),
        );
    }
    if evidence.iter().any(|item| item.changed == Some(true)) {
        return (
            Postcondition::Landed,
            Some("a cited path changed before cancellation; effects outside the cited paths were not observed".into()),
        );
    }
    if evidence.iter().all(|item| item.changed == Some(false)) {
        return (
            Postcondition::NotLanded,
            Some("every cited path probe completed and none changed before cancellation".into()),
        );
    }
    (
        Postcondition::Unknown,
        Some("cited path probes are incomplete".into()),
    )
}

fn read_json_if_exists<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            io::Error::other(format!("corrupt state file '{}': {error}", path.display()))
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn persist_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)
        .map_err(|error| io::Error::other(format!("failed to serialize state: {error}")))?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("state path has no parent directory"))?;
    let tmp = parent.join(format!(
        "{}.tmp",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "state".into())
    ));
    {
        use std::io::Write;
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    sync_dir(parent)
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let file = fs::File::open(dir)?;
        file.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

fn persist_handle_snapshot(path: &Path, snapshot: &ProcessHandleSnapshot) -> io::Result<()> {
    persist_json_atomic(path, snapshot)
}

fn handle_numeric_id(handle: &str) -> Option<u64> {
    handle.rsplit('-').next()?.parse::<u64>().ok()
}

fn max_handle_numeric_id(handle_dir: &Path) -> io::Result<Option<u64>> {
    let mut max = None;
    for entry in fs::read_dir(handle_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if let Some(id) = handle_numeric_id(stem) {
            max = Some(max.map_or(id, |seen: u64| seen.max(id)));
        }
    }
    Ok(max)
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    // SAFETY: signal 0 performs only an existence/permission check and
    // delivers no signal, so the sole preconditions are a valid integer `pid`
    // (from a process handle) and no pointer arguments; EPERM still means the
    // process exists.
    let result = unsafe { libc::kill(pid as i32, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    super::windows_exec::pid_is_alive(pid)
}

#[cfg(not(any(unix, windows)))]
fn pid_is_alive(_pid: u32) -> bool {
    false
}

/// Linux `/proc/<pid>/stat` field 22 (start time in clock ticks), used to tell
/// a live descendant apart from a recycled PID after a restart.
#[cfg(target_os = "linux")]
fn process_starttime_ticks(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rfind(')')?;
    stat[after_comm + 1..]
        .split_whitespace()
        .nth(19)
        .and_then(|field| field.parse::<u64>().ok())
}

#[cfg(not(target_os = "linux"))]
fn process_starttime_ticks(_pid: u32) -> Option<u64> {
    None
}

fn reconcile_durable_handles(
    handle_dir: &Path,
) -> io::Result<(
    Vec<ProcessReconciliation>,
    HashMap<String, ProcessHandleSnapshot>,
)> {
    let mut reconciled = Vec::new();
    let mut reconciled_handles = HashMap::new();
    let mut entries = fs::read_dir(handle_dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(mut snapshot) = read_json_if_exists::<ProcessHandleSnapshot>(&path)? else {
            continue;
        };
        if snapshot.status != "running" {
            continue;
        }
        let (disposition, reason) = match snapshot.pid {
            Some(pid) if pid_is_alive(pid) => {
                // Disambiguate a recycled PID: if the recorded start time no
                // longer matches the current occupant, the original descendant
                // has already exited and its PID was reused.
                let reused = match (snapshot.starttime_ticks, process_starttime_ticks(pid)) {
                    (Some(recorded), Some(current)) => recorded != current,
                    _ => false,
                };
                if reused {
                    (
                        ReconciliationDisposition::Uncertain,
                        "a running record survived a restart but its PID was recycled; completion was not observed"
                            .to_string(),
                    )
                } else {
                    (
                        ReconciliationDisposition::Orphaned,
                        "a live descendant survived a supervisor restart; it was not killed automatically"
                            .to_string(),
                    )
                }
            }
            _ => (
                ReconciliationDisposition::Uncertain,
                "a running record survived a restart but no live descendant was found; completion was not observed"
                    .to_string(),
            ),
        };
        snapshot.status = "uncertain".to_string();
        snapshot.postcondition = Some(Postcondition::Unknown);
        snapshot.postcondition_reason = Some(reason.clone());
        snapshot.orphaned = matches!(disposition, ReconciliationDisposition::Orphaned);
        reconciled.push(ProcessReconciliation {
            handle: snapshot.handle.clone(),
            generation: snapshot.generation,
            pid: snapshot.pid,
            process_group_id: snapshot.process_group_id,
            disposition,
            reason,
        });
        reconciled_handles.insert(snapshot.handle.clone(), snapshot);
    }
    Ok((reconciled, reconciled_handles))
}

async fn capture_stream_live<R>(
    mut reader: R,
    process: Arc<BackgroundProcess>,
    stdout: bool,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
{
    let mut buffer = vec![0; READ_CHUNK_BYTES];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        let mut output = process.output.lock().expect("process output lock poisoned");
        let target = if stdout {
            &mut output.stdout
        } else {
            &mut output.stderr
        };
        let remaining = MAX_ARTIFACT_BYTES.saturating_sub(target.len());
        if remaining > 0 {
            target.extend_from_slice(&buffer[..read.min(remaining)]);
        }
        if read > remaining {
            output.truncated = true;
        }
    }
}

/// Native Windows tools can write UTF-16LE directly between UTF-8 PowerShell
/// lines, including a final UTF-8 stop diagnostic. Decode before redaction,
/// excerpting and retention, using the same view for live and terminal logs.
fn console_text(mut bytes: &[u8], windows: bool) -> String {
    if !windows || (!bytes.contains(&0) && !bytes.starts_with(&[0xff, 0xfe])) {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut text = String::new();
    let mut after_wide = false;
    while !bytes.is_empty() {
        let (pairs, _) = bytes.as_chunks::<2>();
        // Check a short prefix before choosing the line delimiter. A single
        // 0x0a byte can be part of a surrogate pair in UTF-16 (e.g. 😊).
        let mut zeros = 0;
        for pair in pairs.iter().take(8) {
            zeros += usize::from(pair[1] == 0);
            if pair == b"\n\0" || (zeros == 0 && pair.contains(&b'\n')) {
                break;
            }
        }
        let wide = bytes.starts_with(&[0xff, 0xfe]) || zeros >= 6 || (after_wide && zeros > 0);
        let end = if wide {
            pairs
                .iter()
                .position(|pair| pair == b"\n\0")
                .map(|i| 2 * (i + 1))
        } else {
            bytes.iter().position(|&b| b == b'\n').map(|i| i + 1)
        }
        .unwrap_or(bytes.len());
        let (record, rest) = bytes.split_at(end);
        bytes = rest;
        if wide {
            let redirected = record.strip_suffix(b"\r\n\0\r\n\0");
            let line = match redirected {
                Some(body) => redirected_utf16le_line(body, after_wide),
                None => utf16le_line(record, after_wide && record.ends_with(b"\n\0")),
            };
            if let Some(line) = line {
                text.push_str(&line);
                if redirected.is_some() {
                    // A native CR CR LF, for example, leaves a third separator.
                    // Keep the emitted line count and realign the following text.
                    text.push_str("\r\n\r\n");
                    while let Some(tail) = bytes.strip_prefix(b"\r\n\0") {
                        text.push_str("\r\n");
                        bytes = tail;
                    }
                }
                after_wide = true;
                continue;
            }
        }
        text.push_str(&String::from_utf8_lossy(record));
        after_wide = false;
    }
    text
}

/// When PowerShell reads UTF-16LE as UTF-8 before redirecting it, each
/// native CR and LF becomes a separate CRLF followed by the original NUL.
/// Require both separators and valid UTF-8 before interpreting any U+FFFD.
fn redirected_utf16le_line(body: &[u8], after_wide_line: bool) -> Option<String> {
    let mut fragments = std::str::from_utf8(body).ok()?.split('\u{fffd}');
    let first = fragments.next()?.as_bytes();
    if first.len() == body.len() {
        return utf16le_line(body, after_wide_line);
    }
    let mut wide = Vec::with_capacity(body.len());
    wide.extend_from_slice(first);
    for fragment in fragments {
        // Only a replacement at a code unit boundary followed by NUL
        // identifies a lost low byte. Preserve U+FFFD for that unit.
        if !wide.len().is_multiple_of(2) {
            return None;
        }
        wide.extend_from_slice(&0xfffdu16.to_le_bytes());
        wide.extend_from_slice(fragment.strip_prefix('\0')?.as_bytes());
    }
    utf16le_line(&wide, after_wide_line)
}

fn utf16le_line(bytes: &[u8], allow_short: bool) -> Option<String> {
    let bom = bytes.strip_prefix(&[0xff, 0xfe]);
    let (pairs, trailing) = bom.unwrap_or(bytes).as_chunks::<2>();
    if pairs.is_empty() || !trailing.is_empty() {
        return None;
    }
    // Occasional NULs (e.g. a filename separator) are insufficient. Accept
    // short continuation lines only with a UTF-16 newline and aligned NULs.
    if bom.is_none() {
        let zeros = pairs.iter().filter(|pair| pair[1] == 0).count();
        if zeros * 4 < pairs.len() * 3 || (pairs.len() < 8 && !allow_short) {
            return None;
        }
    }
    let mut line = String::new();
    for c in char::decode_utf16(pairs.iter().copied().map(u16::from_le_bytes)) {
        let c = c.ok()?;
        if c.is_control() && !matches!(c, '\r' | '\n' | '\t') {
            return None;
        }
        line.push(c);
    }
    Some(line)
}

fn format_capture(stdout: &str, stderr: &str) -> String {
    match (stdout.is_empty(), stderr.is_empty()) {
        (false, true) => stdout.into(),
        (true, false) => format!("[stderr]\n{stderr}"),
        (false, false) => format!("{stdout}\n[stderr]\n{stderr}"),
        (true, true) => String::new(),
    }
}

/// CAP-03 pointer closure: a verified on-disk spill artifact the model can
/// retrieve without re-running the command. `artifact_capped` says whether the
/// 16 MiB artifact cap itself bit (the artifact is then NOT the full output).
struct SpillPointer<'a> {
    path: &'a Path,
    artifact_capped: bool,
}

pub(crate) const LOG_ROW_CHARS: usize = 2_000;

/// Numbered log rows stay bounded even for a single minified line. Use the
/// same rows to calculate the continuation and to serve read windows.
pub(crate) fn log_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').flat_map(|mut line| {
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            if let Some((cut, _)) = line.char_indices().nth(LOG_ROW_CHARS) {
                let (head, rest) = line.split_at(cut);
                line = rest;
                Some(head)
            } else {
                done = true;
                Some(line)
            }
        })
    })
}

fn spill_marker(pointer: Option<&SpillPointer<'_>>, head: &str) -> String {
    let Some(pointer) = pointer else {
        return "\n[... output truncated; no completed artifact available ...]\n".into();
    };
    let path = pointer.path.to_string_lossy();
    let handle = pointer
        .path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let cap_note = if pointer.artifact_capped {
        " (incomplete capture, 16 MiB limit per stream)"
    } else {
        ""
    };
    if handle.starts_with("process-") {
        let offset = log_lines(head).count();
        format!(
            "\n[... output truncated; retained at {path}{cap_note}; retrieve without re-running: read {{\"path\":\"kepik-output://{handle}\",\"offset\":{offset}}} ...]\n"
        )
    } else {
        format!("\n[... output truncated; retained at {path}{cap_note} ...]\n")
    }
}

fn bounded_excerpt_with_limit(
    text: &str,
    max_chars: usize,
    spill: Option<&SpillPointer<'_>>,
) -> String {
    // Keep the diagnostic tail even with a small limit. Skip construction of
    // a Vec<char> for a potentially multi-megabyte log.
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let tail = (max_chars / 3).max(1).min(max_chars);
    let mut excerpt: String = text.chars().take(max_chars - tail).collect();
    excerpt.push_str(&spill_marker(spill, &excerpt));
    if let Some((start, _)) = tail
        .checked_sub(1)
        .and_then(|n| text.char_indices().rev().nth(n))
    {
        excerpt.push_str(&text[start..]);
    }
    excerpt
}

fn next_ascii_token(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(|ch: char| ch.is_ascii_whitespace()) {
        Some(index) => Some((&trimmed[..index], &trimmed[index..])),
        None => Some((trimmed, "")),
    }
}

fn strip_matching_quotes(text: &str) -> Option<&str> {
    for quote in ['"', '\''] {
        if let Some(inner) = text
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
            .filter(|inner| !inner.contains(quote))
        {
            return Some(inner);
        }
    }
    None
}

fn is_benign_adb_shell_command(mut rest: &str) -> bool {
    while let Some((word, after)) = next_ascii_token(rest) {
        rest = after;
        match word {
            "-s" | "-t" | "-H" | "-P" => {
                let Some((_, after_arg)) = next_ascii_token(rest) else {
                    return false;
                };
                rest = after_arg;
            }
            "-d" | "-e" => {}
            "shell" => {
                let remote = rest.trim();
                if remote.is_empty() {
                    return false;
                }
                let unwrapped = strip_matching_quotes(remote).unwrap_or(remote);
                let Some((first, _)) = next_ascii_token(unwrapped) else {
                    return false;
                };
                let first = strip_matching_quotes(first).unwrap_or(first);
                return matches!(first, "pidof" | "pgrep");
            }
            _ => return false,
        }
    }
    false
}

fn is_benign_exit_command(command: &str) -> bool {
    // The first word cannot explain the exit status of a script, redirect
    // or pipeline. Prefer an unclassified exit to a false no-match verdict.
    if command.contains([
        ';', '&', '|', '>', '<', '`', '$', '(', ')', '{', '}', '\r', '\n', '#',
    ]) {
        return false;
    }
    let Some((first, rest)) = next_ascii_token(command) else {
        return false;
    };
    match first {
        "grep" | "rg" | "pidof" | "pgrep" => true,
        "git" => matches!(next_ascii_token(rest), Some(("diff" | "grep", _))),
        "adb" | "adb.exe" => is_benign_adb_shell_command(rest),
        // PowerShell aliases (notably diff) have different semantics. Unix
        // find returns zero for no matches and nonzero for actual errors.
        "diff" | "test" | "[" => cfg!(unix),
        _ if first.eq_ignore_ascii_case("rg.exe")
            || first.eq_ignore_ascii_case("grep.exe")
            || first.eq_ignore_ascii_case("findstr")
            || first.eq_ignore_ascii_case("findstr.exe")
            || first.eq_ignore_ascii_case("where")
            || first.eq_ignore_ascii_case("where.exe")
            || first.eq_ignore_ascii_case("select-string") =>
        {
            true
        }
        _ => false,
    }
}

fn render_live_output(process: &BackgroundProcess) -> String {
    let output = process.output.lock().expect("process output lock poisoned");
    render_live_output_locked(&output)
}

fn render_live_output_locked(output: &LiveOutput) -> String {
    // F.3 output truth: live render is raw; serving redaction applies once when
    // the proc logs ToolResult is served.
    let stdout = console_text(&output.stdout, cfg!(windows));
    let stderr = console_text(&output.stderr, cfg!(windows));
    format_capture(&stdout, &stderr)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Postcondition {
    Landed,
    NotLanded,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessOutcome {
    pub exit_code: Option<i32>,
    pub cancelled: bool,
    pub timed_out: bool,
    pub postcondition: Postcondition,
    pub postcondition_reason: Option<String>,
    pub output_path: Option<String>,
    pub benign_exit: bool,
    /// A capture/artifact/record failure after the process exited: the exit
    /// code is known, but the observed output may be incomplete, so the run
    /// must never classify as a clean success.
    #[serde(default)]
    pub supervision_failed: bool,
}

impl ProcessOutcome {
    fn from_wait(
        wait: io::Result<WaitResult>,
        command: &str,
        stderr: &str,
        evidence: &[PathEvidence],
    ) -> Self {
        let (status, cancelled, timed_out) = match wait {
            Ok(WaitResult::Exited(status)) => (Ok(status), false, false),
            Ok(WaitResult::Cancelled { status, timed_out }) => (status, true, timed_out),
            Err(error) => {
                let timed_out = error.kind() == io::ErrorKind::TimedOut;
                (Err(error), timed_out, timed_out)
            }
        };
        let exit_code = status
            .as_ref()
            .ok()
            .and_then(std::process::ExitStatus::code);
        let (postcondition, postcondition_reason) = if cancelled {
            classify_cancelled_postcondition(evidence)
        } else {
            classify_completed_postcondition(evidence)
        };
        let mut outcome = Self {
            exit_code,
            cancelled,
            timed_out,
            postcondition,
            postcondition_reason,
            output_path: None,
            benign_exit: !cancelled
                && exit_code == Some(1)
                && stderr.is_empty()
                && evidence.is_empty()
                && is_benign_exit_command(command),
            supervision_failed: false,
        };
        if let Err(error) = status {
            outcome.record_failure(format!("process wait failed: {error}"));
        }
        outcome
    }

    fn record_failure(&mut self, detail: String) {
        self.benign_exit = false;
        self.supervision_failed = true;
        self.postcondition = Postcondition::Unknown;
        self.postcondition_reason = Some(match self.postcondition_reason.take() {
            Some(reason) => format!("{detail}. {reason}"),
            None => detail,
        });
    }

    pub fn classify_status(&self) -> &'static str {
        if self.cancelled {
            match self.postcondition {
                Postcondition::NotLanded => "aborted",
                Postcondition::Landed | Postcondition::Unknown => "uncertain",
            }
        } else if self.benign_exit {
            "benign_no_match"
        } else if self.supervision_failed {
            // The process exited, but its output/record may be incomplete:
            // never report that as a clean success.
            "uncertain"
        } else if self.exit_code == Some(0) {
            // A clean exit is a success. An unverified postcondition (no
            // cited-path probe, or probes that did not all confirm a change)
            // stays visible in `postcondition`/`postcondition_reason` meta;
            // it must not downgrade the run to an error-flavored status,
            // whose model-visible text taught re-verification loops.
            "succeeded"
        } else {
            "failed"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::time::Duration;
    use tempfile::tempdir;

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn windows_console_decodes_mixed_native_and_shell_lines_before_redaction() {
        let shell = "Résultat précédent ☀\r\n";
        let native = "Le sous-système Windows pour Linux n'est pas installé.\r\n\r\n[secret]fixture[/secret] 😊\r\n";
        let stop = "Stopped after native failure on line 3 (exit 1).\r\n";
        let mut bytes = shell.as_bytes().to_vec();
        bytes.extend(wide(native));
        bytes.extend(stop.as_bytes());
        let decoded = console_text(&bytes, true);
        assert_eq!(decoded, format!("{shell}{native}{stop}"));
        let (served, _) = super::super::redact::redact_tool_text(&decoded);
        assert!(!served.contains("fixture"));
        assert!(served.contains("n'est pas installé") && served.contains(stop));
        assert_eq!(console_text(&bytes, false), String::from_utf8_lossy(&bytes));
        assert_eq!(console_text(&wide("\u{feff}確定🔎"), true), "確定🔎");
    }

    #[test]
    fn windows_console_handles_powershell_redirected_wide_lines_without_guessing_accents() {
        let before = "Début\r\n";
        let after = "Stopped after native failure on line 4 (exit 1).\r\n";
        for breaks in ["\r\n", "\r\r\n"] {
            // A UTF-8 reader has already lost the original accented bytes.
            // PowerShell then emits a CRLF for each apparent line ending.
            let native = wide(&format!(
                "Système non installé.{breaks}Pour plus d’informations [secret]fixture[/secret]{breaks}Fin{breaks}"
            ));
            let redirected = String::from_utf8_lossy(&native).replace(['\r', '\n'], "\r\n");
            let capture = format!("{before}{redirected}\r\n{after}");
            let decoded = console_text(capture.as_bytes(), true);
            let separators = "\r\n".repeat(breaks.len());
            assert_eq!(
                decoded,
                format!("{before}Syst�me non install�.{separators}Pour plus d’informations [secret]fixture[/secret]{separators}Fin{separators}\r\n{after}")
            );
            let (served, _) = super::super::redact::redact_tool_text(&decoded);
            assert!(!served.contains("fixture"));
            assert_eq!(console_text(capture.as_bytes(), false), capture);
        }
        // The same four bytes can be literal UTF-16 code units. A genuine
        // wide newline must never trigger the redirected-stream correction.
        let literal = "Native wide output \u{bfef}\u{bd}\r\n";
        assert_eq!(console_text(&wide(literal), true), literal);
        for ambiguous in ["x�\0y".as_bytes(), "�x".as_bytes(), b"\xe9\0"] {
            let mut bytes = wide("Uncertain alignment ");
            bytes.extend_from_slice(ambiguous);
            bytes.extend_from_slice(b"\r\n\0\r\n\0");
            assert_eq!(console_text(&bytes, true), String::from_utf8_lossy(&bytes));
        }
    }

    #[test]
    fn windows_console_preserves_utf8_and_ambiguous_binary_data() {
        let mut invalid_pair = wide("native output");
        invalid_pair.extend(0xd800u16.to_le_bytes());
        let mut partial = wide("incomplete record");
        partial.pop();
        for bytes in [
            "café 🔎\n".as_bytes(),
            b"alpha\0bravo\0charlie\0",
            b"a\0b\0",
            &[0; 24],
            &wide("binary\0with controls"),
            b"a\0b\0c\0d\0e\0f\0g\0h\0plain-text",
            b"a\0b\0c\0d\0e\0f\0",
            &invalid_pair,
            &partial,
        ] {
            assert_eq!(console_text(bytes, true), String::from_utf8_lossy(bytes));
        }
    }

    #[cfg(unix)]
    fn fixture_supervisor() -> (
        ProcessSupervisor,
        tempfile::TempDir,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        use std::os::unix::fs::PermissionsExt;

        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        let output = tempdir().unwrap();
        let bwrap = kepik_home.path().join("bwrap-fixture");
        fs::write(
            &bwrap,
            b"#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o755)).unwrap();
        let sandbox = SandboxConfig::with_bwrap(
            workspace.path(),
            kepik_home.path(),
            Some(bwrap),
            NetworkMode::Isolated,
        )
        .unwrap();
        (
            ProcessSupervisor::new(sandbox, output.path()).unwrap(),
            workspace,
            kepik_home,
            output,
        )
    }

    #[test]
    fn bounded_windows_preserve_the_tail_at_any_budget() {
        let text = format!("{}🔚", "é".repeat(24000));
        for size in [1, 100, 12000, 20000] {
            let shown = bounded_excerpt_with_limit(&text, size, None);
            assert!(shown.ends_with('🔚'));
            assert_eq!(shown.matches('é').count(), size - 1);
            assert!(!shown.contains("retained at"));
        }
        assert_eq!(log_lines("a\n\né").collect::<Vec<_>>(), ["a", "", "é"]);
        assert_eq!(log_lines(&text).last(), Some("🔚"));
    }

    #[test]
    fn uncertain_postcondition_never_reports_success_after_cancel() {
        let outcome = ProcessOutcome {
            exit_code: None,
            cancelled: true,
            timed_out: false,
            postcondition: Postcondition::Unknown,
            postcondition_reason: None,
            output_path: None,
            benign_exit: false,
            supervision_failed: false,
        };
        assert_eq!(outcome.classify_status(), "uncertain");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn supervisor_captures_raw_streams_and_retains_artifact() {
        // F.3 output truth: capture stays RAW (no pattern rewrite). The serving
        // policy applies once when the result is served; the on-disk artifact
        // keeps the bytes the process actually produced. Model/TUI views of the
        // artifact go through the redacted view; only the explicit audited API
        // returns the raw bytes.
        let (supervisor, _workspace, _kepik_home, output) = fixture_supervisor();
        let cancellation = TurnCancellation::default();
        let run = supervisor
            .run_shell(
                "printf 'out sk-abcdefghijklmnop1234'; printf 'err Bearer abcdefghijklmnopqrstuvwx' >&2",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
                &cancellation,
            )
            .await
            .unwrap();
        assert_eq!(run.outcome.classify_status(), "succeeded");
        assert_eq!(run.outcome.exit_code, Some(0));
        assert_eq!(run.outcome.postcondition, Postcondition::Unknown);
        assert!(run
            .outcome
            .postcondition_reason
            .as_deref()
            .unwrap_or_default()
            .contains("no cited path probe"));
        // The in-memory capture is raw; it is redacted at the serving boundary.
        assert!(run.stdout.contains("sk-abcdefghijklmnop1234"));
        assert!(run.stderr.contains("Bearer abcdefghijklmnopqrstuvwx"));
        // The model/TUI view must not leak either secret.
        let view = super::super::redact::redacted_artifact_view(&run.output_path).unwrap();
        let view = String::from_utf8_lossy(&view);
        assert!(!view.contains("sk-abcdefghijklmnop1234"), "{view}");
        assert!(!view.contains("abcdefghijklmnopqrstuvwx"), "{view}");
        assert!(
            view.contains(crate::storage::redaction::PATTERN_MARKER),
            "{view}"
        );
        // The raw bytes are retained on disk for an explicit audited caller.
        let raw = super::super::redact::raw_artifact_bytes(
            "audit: verify the artifact retains the captured bytes",
            &run.output_path,
        )
        .unwrap();
        let raw = String::from_utf8_lossy(&raw);
        assert!(raw.contains("sk-abcdefghijklmnop1234"));
        assert!(raw.contains("abcdefghijklmnopqrstuvwx"));
        assert!(output.path().join(SUPERVISOR_STATE_NAME).is_file());
        assert!(output.path().join(HANDLE_DIR_NAME).is_dir());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn benign_exit_one_is_successful_observation_not_process_failure() {
        let (supervisor, _workspace, _kepik_home, _output) = fixture_supervisor();
        let run = supervisor
            .run_shell(
                "grep does-not-match /dev/null",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(run.outcome.exit_code, Some(1));
        assert!(run.benign_exit);
        assert_eq!(run.outcome.classify_status(), "benign_no_match");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_simple_observations_can_be_benign() {
        let (supervisor, _workspace, _home, _output) = fixture_supervisor();
        for (command, paths) in [
            ("find nonexistent-for-this-test", vec![]),
            ("test -d .; false", vec![]),
            ("test -d .\nfalse", vec![]),
            ("grep no-match /dev/null | false", vec![]),
            ("grep no-match /dev/null", vec!["file".into()]),
        ] {
            let run = supervisor
                .run_shell_with_paths(
                    command,
                    Some(Duration::from_secs(2)),
                    NetworkMode::Isolated,
                    &TurnCancellation::default(),
                    &paths,
                )
                .await
                .unwrap();
            assert_eq!(run.outcome.exit_code, Some(1), "{command}");
            assert!(!run.benign_exit, "{command}");
            assert_eq!(run.outcome.classify_status(), "failed", "{command}");
        }
        assert!(!is_benign_exit_command("find missing"));
        assert!(!is_benign_exit_command("./scripts/test x"));
    }

    #[cfg(any(unix, windows))]
    fn exit_status_with_code(code: u8) -> std::process::ExitStatus {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(i32::from(code) << 8)
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(u32::from(code))
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn pidof_pgrep_and_adb_shell_exit_one_classify_as_benign_observation() {
        for command in [
            "pidof com.example.app",
            "pidof -s com.example.app",
            "pgrep -f com.example.app",
            r#"adb shell "pidof com.example.app""#,
            "adb shell 'pgrep -f com.example.app'",
            "adb shell pidof com.example.app",
            "adb shell pgrep com.example.app",
            r#"adb -s emulator-5554 shell "pidof com.example.app""#,
            "adb -s 192.168.1.10:5555 shell pgrep -f com.example.app",
            r#"adb.exe -s emulator-5554 shell "pidof com.example.app""#,
        ] {
            let outcome = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(1))),
                command,
                "",
                &[],
            );
            assert!(outcome.benign_exit, "{command}");
            assert_eq!(outcome.classify_status(), "benign_no_match", "{command}");

            // Exit code >= 2 must remain a failure.
            let exit_two = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(2))),
                command,
                "",
                &[],
            );
            assert!(!exit_two.benign_exit, "exit 2: {command}");
            assert_eq!(exit_two.classify_status(), "failed", "exit 2: {command}");

            // Non-empty stderr must remain a failure.
            let with_stderr = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(1))),
                command,
                "error: device offline",
                &[],
            );
            assert!(!with_stderr.benign_exit, "stderr: {command}");
            assert_eq!(with_stderr.classify_status(), "failed", "stderr: {command}");
        }

        // Compound, mutating, or malformed commands must never classify as benign.
        for command in [
            "pidof foo && rm bar",
            "pidof foo; rm bar",
            "pgrep foo | xargs kill",
            r#"adb shell "pidof foo && rm bar""#,
            r#"adb shell "pidof foo; am force-stop com.example.app""#,
            r#"adb shell "am force-stop com.example.app""#,
            "adb shell",
            "adb -s shell pidof com.example.app",
            r#"adb shell "pidof com.example.app"#,
            "pkill com.example.app",
        ] {
            let outcome = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(1))),
                command,
                "",
                &[],
            );
            assert!(!outcome.benign_exit, "non-benign: {command}");
            assert_eq!(outcome.classify_status(), "failed", "non-benign: {command}");
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn read_only_search_commands_exit_one_with_empty_stderr_classify_as_benign_observation() {
        for command in [
            "rg needle src/",
            "rg.exe --line-number needle src/",
            "grep -rn needle src/",
            "grep.exe needle file.txt",
            "findstr /S /I needle *.rs",
            "FINDSTR.EXE needle file.txt",
            "where /Q nonexistent_tool",
            "where.exe /Q nonexistent_tool",
            "Select-String -Pattern needle -Path src/*.rs",
            "select-string -Quiet -Pattern needle -Path file.txt",
        ] {
            let outcome = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(1))),
                command,
                "",
                &[],
            );
            assert!(outcome.benign_exit, "{command}");
            assert_eq!(outcome.classify_status(), "benign_no_match", "{command}");

            let exit_two = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(2))),
                command,
                "",
                &[],
            );
            assert!(!exit_two.benign_exit, "exit 2: {command}");
            assert_eq!(exit_two.classify_status(), "failed", "exit 2: {command}");

            let with_stderr = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(1))),
                command,
                "rg: missing.txt: No such file or directory",
                &[],
            );
            assert!(!with_stderr.benign_exit, "stderr: {command}");
            assert_eq!(with_stderr.classify_status(), "failed", "stderr: {command}");
        }

        for unsafe_command in [
            "rg needle | head -n 5",
            "grep needle file.txt && rm file.txt",
            "findstr needle file.txt > out.txt",
            "where git; Remove-Item x",
            "Select-String needle file.txt | Out-File out.txt",
            "Select-String needle file.txt; echo done",
        ] {
            let outcome = ProcessOutcome::from_wait(
                Ok(WaitResult::Exited(exit_status_with_code(1))),
                unsafe_command,
                "",
                &[],
            );
            assert!(!outcome.benign_exit, "non-benign: {unsafe_command}");
            assert_eq!(
                outcome.classify_status(),
                "failed",
                "non-benign: {unsafe_command}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn setup_error_distinguishes_spawn_from_preflight() {
        let (supervisor, _workspace, _home, _output) = fixture_supervisor();
        let network = NetworkMode::Isolated;
        let cancellation = TurnCancellation::default();
        let preflight = supervisor
            .run_shell_with_paths("true", None, network, &cancellation, &["../outside".into()])
            .await
            .unwrap_err();
        assert!(!started_before_error(&preflight));
        // A directory cannot be replaced with a regular file. Both children
        // have already started by the time the initial record is published.
        for handle in ["process-1", "proc-2"] {
            fs::create_dir(supervisor.handle_record_path(handle)).unwrap();
        }
        let foreground = supervisor
            .run_shell("true", None, network, &cancellation)
            .await
            .unwrap_err();
        let background = supervisor.spawn_shell("true", None, network).unwrap_err();
        for error in [foreground, background] {
            assert!(started_before_error(&error), "{error}");
            assert!(error.to_string().contains("initial handle record"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn artifact_failure_preserves_exit_output_and_workspace_evidence() {
        let (supervisor, workspace, _home, output) = fixture_supervisor();
        fs::create_dir(output.path().join("process-1.log")).unwrap();
        let run = supervisor
            .run_shell_with_paths(
                "printf done > marker; printf message; printf warning >&2",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
                &["marker".into()],
            )
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(workspace.path().join("marker")).unwrap(),
            "done"
        );
        assert_eq!(run.path_evidence[0].changed, Some(true));
        assert_eq!(run.stdout, "message");
        assert_eq!(run.stderr, "warning");
        assert_eq!(run.outcome.exit_code, Some(0));
        assert!(!run.outcome.cancelled);
        assert_eq!(run.outcome.classify_status(), "uncertain");
        assert!(run.outcome.output_path.is_none());
        assert!(run.supervision_failed);
        assert!(run.output_truncated);
        assert!(run
            .outcome
            .postcondition_reason
            .unwrap()
            .contains("artifact unavailable"));
        let snapshot: ProcessHandleSnapshot =
            read_json_if_exists(&supervisor.handle_record_path("process-1"))
                .unwrap()
                .unwrap();
        assert_eq!(snapshot.status, "uncertain");
        assert!(snapshot.output_path.is_empty());
        assert!(snapshot.output_truncated);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_capture_keeps_exit_and_the_other_stream() {
        let (supervisor, workspace, _home, output) = fixture_supervisor();
        let command = "printf message; exit 17";
        let plan = supervisor
            .sandbox
            .plan_exec(command, NetworkMode::Isolated)
            .unwrap();
        let mut supervised = supervisor
            .supervise(
                command_for_plan(&plan).unwrap(),
                "process-1".into(),
                output.path().join("process-1.log"),
                CitedOutputs::observe(workspace.path(), &[]).unwrap(),
            )
            .unwrap();
        supervised.stderr_task.abort();
        supervised.stderr_task =
            tokio::spawn(async { Err(io::Error::other("broken pipe fixture")) });
        let result = supervised
            .wait(command, process_timeout(None), &TurnCancellation::default())
            .await;
        assert_eq!(result.stdout_text, "message");
        assert_eq!(result.outcome.exit_code, Some(17));
        assert!(!result.outcome.cancelled);
        assert_eq!(result.outcome.classify_status(), "uncertain");
        assert!(result.output_truncated);
        let reason = result.outcome.postcondition_reason.unwrap();
        assert!(reason.contains("stderr capture failed") && reason.contains("broken pipe fixture"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detached_background_child_holding_pipes_preserves_clean_exit() {
        let (supervisor, _workspace, _home, _output) = fixture_supervisor();
        let run = supervisor
            .run_shell(
                "printf ok; sleep 4 &",
                Some(Duration::from_secs(10)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
            )
            .await
            .unwrap();
        assert!(
            run.supervision >= CAPTURE_DRAIN_TIMEOUT - Duration::from_millis(100),
            "expected capture drain timeout to trigger, got {:?}",
            run.supervision
        );
        assert_eq!(run.stdout, "ok");
        assert_eq!(run.outcome.exit_code, Some(0));
        assert!(!run.supervision_failed);
        assert!(!run.outcome.supervision_failed);
        assert!(!run.output_truncated);
        assert_eq!(run.outcome.classify_status(), "succeeded");
    }

    #[test]
    fn wait_error_preserves_timeout_even_when_reaping_fails() {
        let wait = Ok(WaitResult::Cancelled {
            status: Err(io::Error::other("reap failure fixture")),
            timed_out: true,
        });
        let outcome = ProcessOutcome::from_wait(wait, "test -d .", "", &[]);
        assert!(outcome.timed_out && outcome.cancelled);
        assert_eq!(outcome.exit_code, None);
        assert_eq!(outcome.classify_status(), "uncertain");
        assert!(outcome
            .postcondition_reason
            .unwrap()
            .contains("reap failure fixture"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_record_failure_revokes_benign_no_match() {
        let (supervisor, workspace, _home, output) = fixture_supervisor();
        let command = "grep no-match /dev/null";
        let plan = supervisor
            .sandbox
            .plan_exec(command, NetworkMode::Isolated)
            .unwrap();
        let mut supervised = supervisor
            .supervise(
                command_for_plan(&plan).unwrap(),
                "process-1".into(),
                output.path().join("process-1.log"),
                CitedOutputs::observe(workspace.path(), &[]).unwrap(),
            )
            .unwrap();
        supervised.handle_record = output.path().join("absent-parent/record.json");
        let process = supervised.process.clone();
        let result = supervised
            .wait(command, process_timeout(None), &TurnCancellation::default())
            .await;
        assert_eq!(result.outcome.exit_code, Some(1));
        assert!(!result.outcome.benign_exit);
        assert_eq!(result.outcome.classify_status(), "uncertain");
        assert_eq!(process.snapshot().status, "uncertain");
        assert!(result
            .outcome
            .postcondition_reason
            .unwrap()
            .contains("terminal process record"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn large_output_keeps_head_and_tail_and_writes_full_artifact() {
        let (supervisor, _workspace, _kepik_home, _output) = fixture_supervisor();
        let secret = "sk-abcdefghijklmnop1234";
        let run = supervisor
            .run_shell(
                "printf 'sk-abcdefghijklmnop1234'; i=0; while [ $i -lt 13000 ]; do printf x; i=$((i+1)); done",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
            )
            .await
            .unwrap();
        // A clean exit without a cited-path probe is a succeeded run, not a
        // landed-effect claim: the postcondition stays Unknown in meta.
        assert_eq!(run.outcome.classify_status(), "succeeded");
        assert_eq!(run.outcome.exit_code, Some(0));
        assert_eq!(run.outcome.postcondition, Postcondition::Unknown);
        assert!(run.stdout.contains("output truncated"));
        // Model/TUI artifact views are safe even when the artifact is needed to
        // recover the omitted middle of the excerpt.
        let view = super::super::redact::redacted_artifact_view(&run.output_path).unwrap();
        let view = String::from_utf8_lossy(&view);
        assert!(!view.contains(secret), "{view}");
        assert!(view.contains(crate::storage::redaction::PATTERN_MARKER));
        // The complete captured bytes remain available only through an audited
        // raw-read call, preserving the artifact's evidence value.
        let raw = super::super::redact::raw_artifact_bytes(
            "audit: verify full artifact retention after excerpt truncation",
            &run.output_path,
        )
        .unwrap();
        let raw = String::from_utf8_lossy(&raw);
        assert_eq!(raw.len(), secret.len() + 13_000);
        assert!(raw.starts_with(secret));
        assert!(raw[secret.len()..].chars().all(|c| c == 'x'));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn truncated_excerpt_carries_resolvable_spill_pointer() {
        // CAP-03 exec_offload_dead_code: the served excerpt must carry the
        // verified spill pointer AND a retrieval recipe, so the model can
        // recover the truncated middle without re-running the command.
        let (supervisor, _workspace, _kepik_home, _output) = fixture_supervisor();
        let run = supervisor
            .run_shell(
                "i=0; while [ $i -lt 13000 ]; do printf x; i=$((i+1)); done",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
            )
            .await
            .unwrap();
        assert!(!run.output_truncated, "13000 chars fit the artifact cap");
        assert!(run.excerpt_truncated, "the served excerpt was bounded");
        let path = run.output_path.to_str().unwrap();
        assert!(
            run.stdout.contains(path),
            "served excerpt must embed the exact artifact path"
        );
        assert!(
            run.stdout.contains("retrieve without re-running"),
            "served excerpt must teach the retrieval recipe"
        );
        let artifact = fs::read_to_string(&run.output_path).unwrap();
        assert_eq!(artifact.len(), 13_000, "artifact keeps the full output");
        assert_eq!(
            run.output_sha256,
            Some(format!("{:x}", Sha256::digest(artifact.as_bytes())))
        );
        assert!(artifact.chars().all(|c| c == 'x'));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn artifact_cap_truncation_pointer_stays_truthful() {
        // When the 16 MiB artifact cap itself bites, the pointer must say so:
        // the artifact is then NOT the full output, and the model must not be
        // told otherwise.
        let (supervisor, _workspace, _kepik_home, _output) = fixture_supervisor();
        let run = supervisor
            .run_shell(
                "head -c 17000000 /dev/zero | tr '\\0' 'x'",
                Some(Duration::from_secs(10)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
            )
            .await
            .unwrap();
        assert!(run.output_truncated, "17 MB exceeds the artifact cap");
        let snapshot: ProcessHandleSnapshot =
            read_json_if_exists(&supervisor.handle_record_path("process-1"))
                .unwrap()
                .unwrap();
        assert!(snapshot.output_truncated);
        let path = run.output_path.to_str().unwrap();
        assert!(run.stdout.contains(path));
        assert!(
            run.stdout.contains("16 MiB"),
            "capped artifact must be announced in the pointer"
        );
        assert_eq!(
            fs::metadata(&run.output_path).unwrap().len(),
            (16 * 1024 * 1024) as u64
        );
    }

    #[cfg(windows)]
    #[test]
    fn machine_citations_require_both_command_policy_and_file_grant() {
        use crate::tools::{machine::MachineAccess, windows_exec::OutputScope};
        use mxc_sdk::v1::FilesystemPolicy;
        let temp = tempdir().unwrap();
        let base =
            super::super::sandbox::normalize_windows_cwd(&temp.path().canonicalize().unwrap())
                .unwrap();
        let project = base.join("project");
        let state = base.join("private");
        let logs = base.join("diagnostics");
        for folder in [&project, &state, &logs] {
            fs::create_dir(folder).unwrap();
        }
        let grant = MachineAccess::new(&state).unwrap();
        let name = |p: &Path| p.to_str().unwrap().to_owned();
        let policy = FilesystemPolicy {
            readwrite_paths: vec![name(&project), name(&logs), name(&state)],
            denied_paths: vec![name(&logs.join("excluded"))],
            readonly_paths: vec![name(&logs.join("readonly"))],
            ..Default::default()
        };
        let observe = |paths: &[String]| {
            CitedOutputs::for_command(
                &project,
                paths,
                Some(OutputScope {
                    grant: &grant,
                    policy: Some(&policy),
                }),
            )
        };
        let outside = logs.join("out.log");
        let paths = [
            "out.log".into(),
            name(&outside),
            name(&project.join("out.log")),
        ];
        assert!(CitedOutputs::observe(&project, &paths).is_err());
        let initial = observe(&paths).unwrap();
        assert_eq!(initial.initial().len(), 2);
        fs::write(&outside, b"success").unwrap();
        let after = initial.finish();
        assert_eq!(after[0].changed, Some(false));
        assert_eq!(after[1].changed, Some(true));
        for forbidden in [
            state.join("secret"),
            base.join("not-granted"),
            logs.join("excluded/out"),
            logs.join("readonly/out"),
            logs.join("alias~1/out"),
            PathBuf::from("../diagnostics/out.log"),
            PathBuf::from(".kepik/private"),
        ] {
            assert!(observe(&[name(&forbidden)]).is_err(), "{forbidden:?}");
        }
        let pending = observe(&paths).unwrap();
        fs::hard_link(&outside, state.join("link")).unwrap();
        assert!(pending.finish()[1].error.is_some());
        assert!(observe(&paths).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn trusted_host_cited_outputs_observe_external_path_and_refuse_protected_roots() {
        use crate::tools::{machine::MachineAccess, windows_exec::OutputScope};
        let temp = tempdir().unwrap();
        let base =
            super::super::sandbox::normalize_windows_cwd(&temp.path().canonicalize().unwrap())
                .unwrap();
        let project = base.join("project");
        let state = base.join("private");
        let external = base.join("diagnostics");
        for folder in [&project, &state, &external] {
            fs::create_dir(folder).unwrap();
        }
        let grant = MachineAccess::new(&state).unwrap();
        let name = |p: &Path| p.to_str().unwrap().to_owned();
        let observe = |paths: &[String]| {
            CitedOutputs::for_command(
                &project,
                paths,
                Some(OutputScope {
                    grant: &grant,
                    policy: None,
                }),
            )
        };
        let outside = external.join("out.log");
        let initial = observe(&[name(&outside)]).expect("external cited_path must resolve");
        fs::write(&outside, b"trusted-host-output").unwrap();
        let after = initial.finish();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].changed, Some(true));
        for forbidden in [
            state.join("secret"),
            external.join("alias~1/out"),
            PathBuf::from("../diagnostics/out.log"),
            PathBuf::from(".kepik/private"),
        ] {
            assert!(observe(&[name(&forbidden)]).is_err(), "{forbidden:?}");
        }
    }

    #[test]
    fn invalid_citation_identifies_the_entry_without_granting_access() {
        let root = tempdir().unwrap();
        let paths = ["allowed.txt".into(), "../outside.img".into()];
        let error = CitedOutputs::observe(root.path(), &paths).err().unwrap();
        let message = error.to_string();
        assert!(
            message.contains("invalid cited_paths entry at index 1"),
            "{message}"
        );
        assert!(message.contains("Omit cited_paths for read-only checks"));
        assert!(message.contains("access limits still apply"));
        assert!(!message.contains("administrator"));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn nested_output_baseline_is_read_only() {
        let root = tempdir().unwrap();
        let paths = [
            "new/sub/out.txt".into(),
            "./new/sub/out.txt".into(),
            "still/missing.txt".into(),
        ];
        let outputs = CitedOutputs::observe(root.path(), &paths).unwrap();
        assert_eq!(outputs.initial().len(), 2);
        assert!(outputs
            .initial()
            .iter()
            .all(|e| e.before.is_none() && e.error.is_none()));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        fs::create_dir_all(root.path().join("new/sub")).unwrap();
        fs::write(root.path().join("new/sub/out.txt"), b"done").unwrap();
        let evidence = outputs.finish();
        assert_eq!(evidence[0].changed, Some(true));
        assert_eq!(evidence[0].after.as_ref().unwrap().size, 4);
        assert_eq!(evidence[1].changed, Some(false));
        assert!(!root.path().join("still").exists());
        assert_eq!(
            classify_completed_postcondition(&evidence).0,
            Postcondition::Unknown
        );
    }

    #[test]
    fn nested_output_refuses_unsafe_or_replaced_paths() {
        let root = tempdir().unwrap();
        let other = tempdir().unwrap();
        let outside = other.path().join("sample");
        fs::write(&outside, b"private").unwrap();
        fs::write(root.path().join("file"), b"not a directory").unwrap();
        for path in ["missing/../../escape", "file/new/result", ""] {
            assert!(CitedOutputs::observe(root.path(), &[path.into()]).is_err());
        }
        assert!(
            CitedOutputs::observe(root.path(), &[outside.to_string_lossy().into_owned()]).is_err()
        );
        let target = ["new/sample".to_owned()];
        let outputs = CitedOutputs::observe(root.path(), &target).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.path(), root.path().join("new")).unwrap();
        #[cfg(windows)]
        {
            fs::create_dir(root.path().join("new")).unwrap();
            fs::hard_link(&outside, root.path().join("new/sample")).unwrap();
        }
        let evidence = outputs.finish();
        assert!(evidence[0].error.is_some());
        assert!(evidence[0].after.is_none() && evidence[0].changed.is_none());
        assert_eq!(
            classify_completed_postcondition(&evidence).0,
            Postcondition::Unknown
        );
        assert!(CitedOutputs::observe(root.path(), &target).is_err());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn nested_output_background_command_creates_its_own_parents() {
        let (supervisor, workspace, _home, _output) = fixture_supervisor();
        let initial = supervisor
            .spawn_shell_with_paths(
                "test ! -e logs && mkdir -p logs/build && printf done > logs/build/output.txt",
                Some(Duration::from_secs(5)),
                NetworkMode::Isolated,
                &["logs/build/output.txt".into()],
            )
            .unwrap();
        let terminal = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let current = supervisor.status(&initial.handle).unwrap();
                if current.status != "running" {
                    break current;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(terminal.exit_code, Some(0));
        assert_eq!(terminal.postcondition, Some(Postcondition::Landed));
        assert_eq!(
            fs::read_to_string(workspace.path().join("logs/build/output.txt")).unwrap(),
            "done"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cited_path_probe_proves_landed_mutation() {
        let (supervisor, workspace, _kepik_home, _output) = fixture_supervisor();
        let target = workspace.path().join("result.txt");
        let cited = vec![target.to_string_lossy().into_owned()];
        let run = supervisor
            .run_shell_with_paths(
                "printf landed > result.txt",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
                &cited,
            )
            .await
            .unwrap();
        assert_eq!(run.outcome.postcondition, Postcondition::Landed);
        assert_eq!(run.path_evidence.len(), 1);
        assert_eq!(run.path_evidence[0].changed, Some(true));
        assert!(run.path_evidence[0].before.is_none());
        assert!(run.path_evidence[0].after.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_with_unchanged_cited_path_proves_not_landed() {
        let (supervisor, workspace, _kepik_home, _output) = fixture_supervisor();
        let target = workspace.path().join("unchanged.txt");
        fs::write(&target, "same").unwrap();
        let cited = vec![target.to_string_lossy().into_owned()];
        let cancellation = TurnCancellation::default();
        let worker_cancellation = cancellation.clone();
        let worker = tokio::spawn(async move {
            supervisor
                .run_shell_with_paths(
                    "sleep 30",
                    Some(Duration::from_secs(30)),
                    NetworkMode::Isolated,
                    &worker_cancellation,
                    &cited,
                )
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancellation.cancel();
        let run = tokio::time::timeout(Duration::from_secs(3), worker)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.outcome.postcondition, Postcondition::NotLanded);
        assert_eq!(run.path_evidence[0].changed, Some(false));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_with_changed_cited_path_proves_landed() {
        let (supervisor, workspace, _kepik_home, _output) = fixture_supervisor();
        let target = workspace.path().join("changed.txt");
        fs::write(&target, "before").unwrap();
        let cited = vec![target.to_string_lossy().into_owned()];
        let cancellation = TurnCancellation::default();
        let worker_cancellation = cancellation.clone();
        let worker = tokio::spawn(async move {
            supervisor
                .run_shell_with_paths(
                    "printf after > changed.txt; sleep 30",
                    Some(Duration::from_secs(30)),
                    NetworkMode::Isolated,
                    &worker_cancellation,
                    &cited,
                )
                .await
                .unwrap()
        });
        for _ in 0..100 {
            if fs::read_to_string(&target).unwrap() == "after" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), "after");
        cancellation.cancel();
        let run = tokio::time::timeout(Duration::from_secs(3), worker)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.outcome.postcondition, Postcondition::Landed);
        assert_eq!(run.path_evidence[0].changed, Some(true));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_kills_process_group_and_marks_postcondition_unknown() {
        let (supervisor, workspace, _kepik_home, _output) = fixture_supervisor();
        let marker = workspace.path().join("child.pid");
        let command = format!(
            "sleep 30 & child=$!; echo $child > '{}'; wait",
            marker.display()
        );
        let cancellation = TurnCancellation::default();
        let worker_cancellation = cancellation.clone();
        let worker = tokio::spawn(async move {
            supervisor
                .run_shell(
                    &command,
                    Some(Duration::from_secs(30)),
                    NetworkMode::Isolated,
                    &worker_cancellation,
                )
                .await
                .unwrap()
        });
        for _ in 0..100 {
            if marker.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(marker.exists(), "child process never started");
        cancellation.cancel();
        let run = tokio::time::timeout(Duration::from_secs(3), worker)
            .await
            .unwrap()
            .unwrap();
        assert!(run.outcome.cancelled);
        assert_eq!(run.outcome.postcondition, Postcondition::Unknown);
        assert_eq!(run.outcome.classify_status(), "uncertain");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_handle_exposes_live_logs_and_terminal_status() {
        let (supervisor, _workspace, _kepik_home, _output) = fixture_supervisor();
        let initial = supervisor
            .spawn_shell(
                "printf background; sleep 0.1",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
            )
            .unwrap();
        assert_eq!(initial.status, "running");
        assert!(initial.pid.is_some());
        let logs = supervisor.logs(&initial.handle, 100).unwrap();
        assert_eq!(logs.handle, initial.handle);
        let terminal = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let status = supervisor.status(&initial.handle).unwrap();
                if status.status != "running" {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(terminal.status, "succeeded");
        assert_eq!(terminal.exit_code, Some(0));
        assert_eq!(terminal.postcondition, Some(Postcondition::Unknown));
        assert!(!terminal.orphaned);
        assert!(terminal
            .postcondition_reason
            .as_deref()
            .unwrap_or_default()
            .contains("no cited path probe"));
        let logs = supervisor.logs(&initial.handle, 100).unwrap();
        assert!(logs.text.contains("background"));
        assert!(std::path::Path::new(&terminal.output_path).is_file());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_kill_reaps_and_returns_uncertain_snapshot() {
        let (supervisor, _workspace, _kepik_home, _output) = fixture_supervisor();
        let initial = supervisor
            .spawn_shell(
                "printf before-kill; sleep 30",
                Some(Duration::from_secs(30)),
                NetworkMode::Isolated,
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if supervisor
                    .logs(&initial.handle, 100)
                    .unwrap()
                    .text
                    .contains("before-kill")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let terminal =
            tokio::time::timeout(Duration::from_secs(3), supervisor.kill(&initial.handle))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(terminal.status, "uncertain");
        assert!(terminal.cancelled);
        assert_eq!(terminal.postcondition, Some(Postcondition::Unknown));
        assert!(supervisor
            .logs(&initial.handle, 100)
            .unwrap()
            .text
            .contains("before-kill"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fresh_supervisor_reconciles_live_background_handle_as_orphaned() {
        let (supervisor, workspace, kepik_home, output) = fixture_supervisor();
        let handle = supervisor
            .spawn_shell(
                "sleep 30",
                Some(Duration::from_secs(30)),
                NetworkMode::Isolated,
            )
            .unwrap()
            .handle;
        let fresh = ProcessSupervisor::new(
            SandboxConfig::with_bwrap(
                workspace.path(),
                kepik_home.path(),
                Some(kepik_home.path().join("bwrap-fixture")),
                NetworkMode::Isolated,
            )
            .unwrap(),
            output.path(),
        )
        .unwrap();
        assert!(fresh.generation() > supervisor.generation());
        let snapshot = fresh.status(&handle).unwrap();
        assert_eq!(snapshot.status, "uncertain");
        assert!(snapshot.orphaned);
        assert_eq!(snapshot.postcondition, Some(Postcondition::Unknown));
        assert_eq!(fresh.reconciliation_report().len(), 1);
        assert_eq!(
            fresh.reconciliation_report()[0].disposition,
            ReconciliationDisposition::Orphaned
        );
        // Startup reconciliation reports the descendant and deliberately does
        // not kill it. The original owner still performs explicit cleanup.
        assert!(snapshot.pid.is_some_and(pid_is_alive));
        supervisor.shutdown().await;
    }

    #[cfg(unix)]
    #[test]
    fn denied_environment_names_are_not_allowlisted() {
        assert!(denied_env_key("GITHUB_TOKEN"));
        assert!(denied_env_key("SERVICE_SECRET"));
        assert!(denied_env_key("PROVIDER_KEY"));
        assert!(denied_env_key("SSH_AUTH_SOCK"));
        assert!(!denied_env_key("PATH"));
    }

    #[cfg(unix)]
    #[test]
    fn scrub_environment_is_the_single_allowlist_policy_for_process_children() {
        // CAP-03 mutation pin (py_env_unscrubbed_vs_exec): the shared
        // constructor must drop credential names, secret-shaped values on
        // allowlisted names, and empty values — for ANY process-like tool
        // that routes through it (exec/proc today, the future py port).
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        use std::os::unix::fs::PermissionsExt;
        // plan_shell requires a real bwrap executable; the allowlist policy under
        // test is independent of the sandbox binary, so a passthrough fixture is
        // sufficient (same pattern as the process-supervisor fixture above).
        let bwrap = kepik_home.path().join("bwrap-fixture");
        fs::write(
            &bwrap,
            b"#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o755)).unwrap();
        let sandbox = SandboxConfig::with_bwrap(
            workspace.path(),
            kepik_home.path(),
            Some(bwrap),
            NetworkMode::Isolated,
        )
        .unwrap();
        let plan = sandbox.plan_shell("true").unwrap();
        let source = vec![
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("HOME".to_string(), "/home/fixture".to_string()),
            (
                "KEPIK_API_KEY".to_string(),
                "sk-abcdefghijklmnop".to_string(),
            ),
            (
                "GITHUB_TOKEN".to_string(),
                "ghp_abcdefghijklmnop".to_string(),
            ),
            (
                "SERVICE_SECRET".to_string(),
                "plain-secret-value".to_string(),
            ),
            ("MY_TOKEN".to_string(), "tok".to_string()),
            ("SSH_AUTH_SOCK".to_string(), "/tmp/agent.sock".to_string()),
            ("LANG".to_string(), "C.UTF-8".to_string()),
            ("TMPDIR".to_string(), String::new()),
            (
                "XDG_CONFIG_HOME".to_string(),
                "sk-secret-shaped".to_string(),
            ),
            ("KEPIK_DT_SESSION".to_string(), "sess-1".to_string()),
            ("UNLISTED_VAR".to_string(), "visible".to_string()),
        ];
        let env: HashMap<String, String> = scrub_environment(&plan, source).into_iter().collect();
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin:/bin"));
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/fixture"));
        assert_eq!(env.get("LANG").map(String::as_str), Some("C.UTF-8"));
        assert_eq!(
            env.get("KEPIK_DT_SESSION").map(String::as_str),
            Some("sess-1")
        );
        assert_eq!(
            env.get("KEPIK_HOME"),
            Some(&kepik_home.path().to_string_lossy().into_owned())
        );
        for denied in [
            "KEPIK_API_KEY",
            "GITHUB_TOKEN",
            "SERVICE_SECRET",
            "MY_TOKEN",
            "SSH_AUTH_SOCK",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "UNLISTED_VAR",
        ] {
            assert!(!env.contains_key(denied), "{denied} must not reach a child");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_children_never_observe_credential_environment() {
        // CAP-03 mutation pin (py_env_unscrubbed_vs_exec): with credential
        // names set in the PARENT env, every process-like child (foreground
        // exec AND background proc) must observe none of them. The injected
        // names are all denied by policy, so concurrent tests' children stay
        // clean too; a Drop guard restores the parent env even on panic.
        struct EnvGuard;
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                for key in ["KEPIK_API_KEY", "GITHUB_TOKEN", "SERVICE_SECRET"] {
                    std::env::remove_var(key);
                }
            }
        }
        std::env::set_var("KEPIK_API_KEY", "sk-injected-credential-value");
        std::env::set_var("GITHUB_TOKEN", "ghp-injected-credential-value");
        std::env::set_var("SERVICE_SECRET", "injected-credential-value");
        let _guard = EnvGuard;
        let (supervisor, _workspace, _kepik_home, _output) = fixture_supervisor();
        let run = supervisor
            .run_shell(
                "env",
                Some(Duration::from_secs(2)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
            )
            .await
            .unwrap();
        let background = supervisor
            .spawn_shell("env", Some(Duration::from_secs(2)), NetworkMode::Isolated)
            .unwrap();
        let terminal = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let status = supervisor.status(&background.handle).unwrap();
                if status.status != "running" {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(terminal.status, "succeeded");
        assert_eq!(terminal.postcondition, Some(Postcondition::Unknown));
        let logs = supervisor.logs(&background.handle, 100_000).unwrap();
        for text in [&run.stdout, &logs.text] {
            for forbidden in [
                "KEPIK_API_KEY",
                "GITHUB_TOKEN",
                "SERVICE_SECRET",
                "sk-injected",
                "ghp-injected",
                "injected-credential",
            ] {
                assert!(!text.contains(forbidden), "child env leaked {forbidden}");
            }
            for line in text.lines() {
                if let Some((name, _)) = line.split_once('=') {
                    assert!(
                        !denied_env_key(name),
                        "child env carries denied name {name}"
                    );
                }
            }
        }
    }
}

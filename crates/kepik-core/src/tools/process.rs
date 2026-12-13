//! Supervised process execution shared by the `exec` and future `proc` tools.
//!
//! The types are intentionally usable before process execution is enabled in
//! the daemon. They make cancellation/postcondition truth explicit and prevent
//! future executors from conflating a killed process with a clean failure.

use super::capability::{Access, PathCapability};
use super::sandbox::{NetworkMode, SandboxConfig};
use crate::cancellation::TurnCancellation;
use crate::tools::redact::pattern_secret_probe;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::Notify;
use tokio::time::Instant;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ARTIFACT_BYTES: usize = 16 * 1024 * 1024;
const MAX_MODEL_OUTPUT_CHARS: usize = 12_000;
const EXCERPT_HEAD_CHARS: usize = 8_000;
const EXCERPT_TAIL_CHARS: usize = 4_000;
const READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_SIGNATURE_HASH_BYTES: usize = 1024 * 1024;
const CAPTURE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const HANDLE_DIR_NAME: &str = "handles";
const SUPERVISOR_STATE_NAME: &str = "supervisor.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRun {
    pub outcome: ProcessOutcome,
    /// One shared excerpt budget for both streams in a foreground receipt.
    pub(crate) output_excerpt: String,
    pub stdout: String,
    pub stderr: String,
    pub output_path: PathBuf,
    pub output_truncated: bool,
    /// The served excerpt was length-bounded (head+marker+tail), independent
    /// of `output_truncated`, which reports the 16 MiB artifact cap.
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
        let plan = self.sandbox.plan_shell_with_network(command, network)?;
        let cited_paths = resolve_cited_paths(self.sandbox.workspace(), cited_paths)?;
        let initial_evidence = capture_initial_evidence(&cited_paths)?;
        let output_id = self.reserve_handle_id()?;
        let handle = format!("proc-{output_id}");
        let output_path = self.output_dir.join(format!("{handle}.log"));
        fs::write(&output_path, [])?;
        let (mut child, guard) = command_for_plan(&plan)?;
        let pid = child.id();
        let starttime_ticks = pid.and_then(process_starttime_ticks);
        let process = Arc::new(BackgroundProcess {
            snapshot: Mutex::new(ProcessHandleSnapshot {
                handle: handle.clone(),
                generation: self.generation,
                status: "running".into(),
                pid,
                process_group_id: pid,
                starttime_ticks,
                output_path: output_path.to_string_lossy().into_owned(),
                exit_code: None,
                cancelled: false,
                timed_out: false,
                postcondition: None,
                postcondition_reason: None,
                output_truncated: false,
                benign_exit: false,
                orphaned: false,
                path_evidence: initial_evidence.clone(),
            }),
            output: Mutex::new(LiveOutput::default()),
            cancellation: TurnCancellation::default(),
            done: Notify::new(),
        });
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("supervised process has no stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("supervised process has no stderr pipe"))?;
        let output_path_for_task = output_path.clone();
        let handle_record_for_task = self.handle_record_path(&handle);
        // The durable record must exist before the handle is advertised; a
        // supervisor restart cannot reconcile a handle it never wrote.
        if let Err(error) = persist_handle_snapshot(&handle_record_for_task, &process.snapshot()) {
            guard.terminate_sync();
            let _ = child.start_kill();
            return Err(error);
        }
        self.handles
            .lock()
            .expect("process handle lock poisoned")
            .insert(handle.clone(), process.clone());
        let command_for_status = command.to_owned();
        let cited_paths_for_task = cited_paths.clone();
        let cancellation = process.cancellation.clone();
        let process_for_task = process.clone();
        tokio::spawn(async move {
            let stdout_task =
                tokio::spawn(capture_stream_live(stdout, process_for_task.clone(), true));
            let stderr_task =
                tokio::spawn(capture_stream_live(stderr, process_for_task.clone(), false));
            let wait_result = wait_for_child(
                &mut child,
                &guard,
                timeout.unwrap_or(DEFAULT_TIMEOUT).min(MAX_TIMEOUT),
                &cancellation,
            )
            .await;
            if finish_live_capture_tasks(stdout_task, stderr_task, &guard)
                .await
                .is_err()
            {
                {
                    let mut snapshot = process_for_task
                        .snapshot
                        .lock()
                        .expect("process snapshot lock poisoned");
                    snapshot.status = "uncertain".into();
                    snapshot.cancelled = true;
                    snapshot.postcondition = Some(Postcondition::Unknown);
                    snapshot.postcondition_reason = Some(
                        "process output pipes did not drain; effects were not fully observed"
                            .into(),
                    );
                    snapshot.output_truncated = process_for_task
                        .output
                        .lock()
                        .expect("process output lock poisoned")
                        .truncated;
                }
                let _ =
                    tokio::fs::write(&output_path_for_task, render_live_output(&process_for_task))
                        .await;
                let _ =
                    persist_handle_snapshot(&handle_record_for_task, &process_for_task.snapshot());
                process_for_task.done.notify_waiters();
                return;
            }
            let result = match wait_result {
                Ok(result) => result,
                Err(error) => {
                    {
                        let mut snapshot = process_for_task
                            .snapshot
                            .lock()
                            .expect("process snapshot lock poisoned");
                        snapshot.status = "uncertain".into();
                        snapshot.postcondition = Some(Postcondition::Unknown);
                        snapshot.postcondition_reason =
                            Some(format!("process wait failed: {error}"));
                        snapshot.cancelled = true;
                        snapshot.output_truncated = process_for_task
                            .output
                            .lock()
                            .expect("process output lock poisoned")
                            .truncated;
                        snapshot.exit_code = None;
                    }
                    let _ = tokio::fs::write(
                        &output_path_for_task,
                        render_live_output(&process_for_task),
                    )
                    .await;
                    let _ = persist_handle_snapshot(
                        &handle_record_for_task,
                        &process_for_task.snapshot(),
                    );
                    let _ = error;
                    process_for_task.done.notify_waiters();
                    return;
                }
            };
            let (rendered, truncated) = {
                let live = process_for_task
                    .output
                    .lock()
                    .expect("process output lock poisoned");
                (render_live_output_locked(&live), live.truncated)
            };
            let path_evidence = capture_final_evidence(&cited_paths_for_task, &initial_evidence);
            let _ = tokio::fs::write(&output_path_for_task, rendered.as_bytes()).await;
            let (
                status,
                exit_code,
                cancelled,
                timed_out,
                postcondition,
                postcondition_reason,
                benign_exit,
            ) = match result {
                WaitResult::Exited(status) => {
                    let code = status.code();
                    let benign_exit =
                        code == Some(1) && is_benign_exit_command(&command_for_status);
                    let (postcondition, reason) = classify_completed_postcondition(&path_evidence);
                    let status = if postcondition == Postcondition::Unknown {
                        "uncertain"
                    } else if code == Some(0) || benign_exit {
                        "succeeded"
                    } else {
                        "failed"
                    };
                    (
                        status,
                        code,
                        false,
                        false,
                        postcondition,
                        reason,
                        benign_exit,
                    )
                }
                WaitResult::Cancelled { status, timed_out } => {
                    let (postcondition, reason) = classify_cancelled_postcondition(&path_evidence);
                    (
                        "uncertain",
                        status.and_then(|status| status.code()),
                        true,
                        timed_out,
                        postcondition,
                        reason,
                        false,
                    )
                }
            };
            let mut snapshot = process_for_task
                .snapshot
                .lock()
                .expect("process snapshot lock poisoned");
            snapshot.status = status.into();
            snapshot.exit_code = exit_code;
            snapshot.cancelled = cancelled;
            snapshot.timed_out = timed_out;
            snapshot.postcondition = Some(postcondition);
            snapshot.postcondition_reason = postcondition_reason;
            snapshot.output_truncated = truncated;
            snapshot.benign_exit = benign_exit;
            snapshot.path_evidence = path_evidence;
            drop(snapshot);
            let _ = persist_handle_snapshot(&handle_record_for_task, &process_for_task.snapshot());
            process_for_task.done.notify_waiters();
        });
        Ok(process.snapshot())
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
        let spill = artifact_path.exists().then_some(SpillPointer {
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
        let text = if live.is_empty() && snapshot.status != "running" {
            let fallback = super::redact::redacted_artifact_view(artifact_path)
                .ok()
                .map(|bytes| {
                    let len = bytes.len().min(MAX_ARTIFACT_BYTES);
                    String::from_utf8_lossy(&bytes[..len]).into_owned()
                });
            match fallback {
                Some(text) => bounded_excerpt_with_limit(&text, max_chars.max(1), spill.as_ref()),
                None => live,
            }
        } else {
            bounded_excerpt_with_limit(&live, max_chars.max(1), spill.as_ref())
        };
        Ok(ProcessLogs {
            handle: snapshot.handle,
            status: snapshot.status,
            text,
            truncated: snapshot.output_truncated,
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
        let plan = self.sandbox.plan_shell_with_network(command, network)?;
        let cited_paths = resolve_cited_paths(self.sandbox.workspace(), cited_paths)?;
        let initial_evidence = capture_initial_evidence(&cited_paths)?;
        let output_id = self.reserve_handle_id()?;
        let output_path = self.output_dir.join(format!("process-{output_id}.log"));
        let (mut child, guard) = command_for_plan(&plan)?;
        let pid = child.id();
        let starttime_ticks = pid.and_then(process_starttime_ticks);
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("supervised process has no stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("supervised process has no stderr pipe"))?;
        let handle_record = self.handle_record_path(&format!("process-{output_id}"));
        let running_snapshot = ProcessHandleSnapshot {
            handle: format!("process-{output_id}"),
            generation: self.generation,
            status: "running".into(),
            pid,
            process_group_id: pid,
            starttime_ticks,
            output_path: output_path.to_string_lossy().into_owned(),
            exit_code: None,
            cancelled: false,
            timed_out: false,
            postcondition: None,
            postcondition_reason: None,
            output_truncated: false,
            benign_exit: false,
            orphaned: false,
            path_evidence: initial_evidence.clone(),
        };
        if let Err(error) = persist_handle_snapshot(&handle_record, &running_snapshot) {
            guard.terminate_sync();
            let _ = child.start_kill();
            return Err(error);
        }
        let stdout_task = tokio::spawn(capture_stream(stdout));
        let stderr_task = tokio::spawn(capture_stream(stderr));
        let deadline = timeout.unwrap_or(DEFAULT_TIMEOUT).min(MAX_TIMEOUT);
        let wait_result = wait_for_child(&mut child, &guard, deadline, cancellation).await;
        let capture = finish_capture_tasks(stdout_task, stderr_task, &guard).await;
        if capture.is_err() {
            let path_evidence = capture_final_evidence(&cited_paths, &initial_evidence);
            let output =
                "[uncertain: process output pipes did not drain; process group was reaped]";
            tokio::fs::write(&output_path, output.as_bytes()).await?;
            let outcome = ProcessOutcome {
                exit_code: None,
                cancelled: true,
                timed_out: false,
                postcondition: Postcondition::Unknown,
                postcondition_reason: Some(
                    "process output pipes did not drain; effects were not fully observed".into(),
                ),
                output_path: Some(output_path.to_string_lossy().into_owned()),
                benign_exit: false,
            };
            persist_handle_snapshot(
                &handle_record,
                &snapshot_for_outcome(
                    &format!("process-{output_id}"),
                    self.generation,
                    &output_path,
                    &path_evidence,
                    &outcome,
                ),
            )?;
            return Ok(ProcessRun {
                outcome,
                output_excerpt: output.to_owned(),
                stdout: output.into(),
                stderr: String::new(),
                output_path,
                output_truncated: true,
                excerpt_truncated: false,
                benign_exit: false,
                path_evidence,
            });
        }
        let (stdout, stderr) = capture.expect("capture timeout checked");
        // F.3 output truth: capture stays RAW. The serving policy applies once
        // when the ToolResult is served; the on-disk artifact keeps the bytes
        // the process produced (the oracle scrubs only known auth values there,
        // a tracked residual outside this slice).
        let stdout_text = String::from_utf8_lossy(&stdout.bytes).into_owned();
        let stderr_text = String::from_utf8_lossy(&stderr.bytes).into_owned();
        let output = format_capture(&stdout_text, &stderr_text);
        tokio::fs::write(&output_path, output.as_bytes()).await?;
        let output_truncated = stdout.truncated || stderr.truncated;
        // CAP-03 pointer closure: the spill artifact was just written; verify
        // it exists before advertising it, then embed the exact path plus a
        // retrieval recipe in the served excerpt so the model can recover the
        // truncated middle without re-running the command. The path is
        // KEPIK_HOME scratch (no secret content); serving redaction still
        // applies uniformly to the whole excerpt at the serving boundary.
        let spill = tokio::fs::metadata(&output_path)
            .await
            .ok()
            .map(|_| SpillPointer {
                path: output_path.as_path(),
                artifact_capped: output_truncated,
            });
        let excerpt_truncated = output.chars().count() > MAX_MODEL_OUTPUT_CHARS;
        let path_evidence = capture_final_evidence(&cited_paths, &initial_evidence);
        let (exit_code, cancelled, timed_out, postcondition, postcondition_reason, benign_exit) =
            match wait_result? {
                WaitResult::Exited(status) => {
                    let benign_exit = status.code() == Some(1) && is_benign_exit_command(command);
                    let (postcondition, reason) = classify_completed_postcondition(&path_evidence);
                    (
                        status.code(),
                        false,
                        false,
                        postcondition,
                        reason,
                        benign_exit,
                    )
                }
                WaitResult::Cancelled { status, timed_out } => {
                    let (postcondition, reason) = classify_cancelled_postcondition(&path_evidence);
                    (
                        status.and_then(|status| status.code()),
                        true,
                        timed_out,
                        postcondition,
                        reason,
                        false,
                    )
                }
            };
        let mut outcome = ProcessOutcome {
            exit_code,
            cancelled,
            timed_out,
            postcondition,
            postcondition_reason,
            output_path: Some(output_path.to_string_lossy().into_owned()),
            benign_exit,
        };
        // A terminal record write failure must never turn a completed effect
        // into an error that the caller reports as "not executed". The result
        // is demoted to uncertain instead.
        if let Err(error) = persist_handle_snapshot(
            &handle_record,
            &snapshot_for_outcome(
                &format!("process-{output_id}"),
                self.generation,
                &output_path,
                &path_evidence,
                &outcome,
            ),
        ) {
            outcome.postcondition = Postcondition::Unknown;
            outcome.postcondition_reason = Some(format!(
                "the process ran but its durable handle record could not be written: {error}"
            ));
        }
        Ok(ProcessRun {
            outcome,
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
            benign_exit,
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

#[derive(Debug)]
enum WaitResult {
    Exited(std::process::ExitStatus),
    Cancelled {
        status: Option<std::process::ExitStatus>,
        timed_out: bool,
    },
}

#[cfg(windows)]
mod windows_job {
    use std::ffi::c_void;
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use tokio::process::Child;

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[repr(C)]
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
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            h_job: *mut c_void,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: *mut c_void, h_process: *mut c_void) -> i32;
        fn TerminateJobObject(h_job: *mut c_void, u_exit_code: u32) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut c_void;
        fn GetExitCodeProcess(h_process: *mut c_void, lp_exit_code: *mut u32) -> i32;
    }

    #[derive(Debug)]
    pub(super) struct WindowsJobObject {
        handle: *mut c_void,
    }

    // Win32 kernel Job Object handles are process-global and thread-safe to
    // terminate or close from any thread.
    unsafe impl Send for WindowsJobObject {}
    unsafe impl Sync for WindowsJobObject {}

    impl WindowsJobObject {
        pub(super) fn new() -> io::Result<Self> {
            let handle = unsafe { CreateJobObjectW(null_mut(), null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut info: JobObjectExtendedLimitInformation = unsafe { zeroed() };
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    (&info as *const JobObjectExtendedLimitInformation).cast::<c_void>(),
                    size_of::<JobObjectExtendedLimitInformation>() as u32,
                )
            };
            if ok == 0 {
                let err = io::Error::last_os_error();
                unsafe {
                    CloseHandle(handle);
                }
                return Err(err);
            }
            Ok(Self { handle })
        }

        pub(super) fn assign_child(&self, child: &Child) -> io::Result<()> {
            let Some(raw_process) = child.raw_handle() else {
                return Ok(());
            };
            let ok = unsafe { AssignProcessToJobObject(self.handle, raw_process.cast::<c_void>()) };
            if ok != 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            // If the child exited before assignment completed, nothing remains
            // to contain. Otherwise fail closed so the caller kills the child.
            let mut exit_code: u32 = STILL_ACTIVE;
            let queried = unsafe {
                GetExitCodeProcess(raw_process.cast::<c_void>(), &mut exit_code as *mut u32)
            };
            if queried != 0 && exit_code != STILL_ACTIVE {
                return Ok(());
            }
            Err(err)
        }

        pub(super) fn terminate(&self) -> io::Result<()> {
            let ok = unsafe { TerminateJobObject(self.handle, 1) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for WindowsJobObject {
        fn drop(&mut self) {
            unsafe {
                let _ = TerminateJobObject(self.handle, 1);
                let _ = CloseHandle(self.handle);
            }
        }
    }

    pub(super) fn pid_is_alive(pid: u32) -> bool {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code as *mut u32) };
        unsafe {
            CloseHandle(handle);
        }
        ok != 0 && exit_code == STILL_ACTIVE
    }
}

struct ProcessTreeGuard {
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<Arc<windows_job::WindowsJobObject>>,
}

impl ProcessTreeGuard {
    fn terminate_sync(&self) {
        #[cfg(unix)]
        kill_process_group_sync(self.pid);
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
    }

    async fn terminate(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            terminate_process_group_pid(self.pid).await
        }
        #[cfg(windows)]
        {
            if let Some(job) = &self.job {
                job.terminate()?;
            }
            Ok(())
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
            guard.terminate().await?;
            return Ok(WaitResult::Cancelled {
                status: Some(child.wait().await?),
                timed_out,
            });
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
            let result = unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
            if result != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                return Err(io::Error::last_os_error());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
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

async fn finish_live_capture_tasks(
    mut stdout_task: tokio::task::JoinHandle<io::Result<()>>,
    mut stderr_task: tokio::task::JoinHandle<io::Result<()>>,
    guard: &ProcessTreeGuard,
) -> io::Result<()> {
    let stdout = tokio::time::timeout(CAPTURE_DRAIN_TIMEOUT, &mut stdout_task).await;
    if stdout.is_err() {
        let _ = guard.terminate().await;
        stderr_task.abort();
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "stdout capture did not drain after process exit",
        ));
    }
    let stderr = tokio::time::timeout(CAPTURE_DRAIN_TIMEOUT, &mut stderr_task).await;
    if stderr.is_err() {
        let _ = guard.terminate().await;
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "stderr capture did not drain after process exit",
        ));
    }
    stdout
        .expect("stdout timeout checked")
        .map_err(|error| io::Error::other(format!("stdout capture failed: {error}")))??;
    stderr
        .expect("stderr timeout checked")
        .map_err(|error| io::Error::other(format!("stderr capture failed: {error}")))??;
    Ok(())
}

async fn finish_capture_tasks(
    mut stdout_task: tokio::task::JoinHandle<io::Result<CapturedStream>>,
    mut stderr_task: tokio::task::JoinHandle<io::Result<CapturedStream>>,
    guard: &ProcessTreeGuard,
) -> io::Result<(CapturedStream, CapturedStream)> {
    let stdout = tokio::time::timeout(CAPTURE_DRAIN_TIMEOUT, &mut stdout_task).await;
    if stdout.is_err() {
        let _ = guard.terminate().await;
        stderr_task.abort();
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "stdout capture did not drain after process exit",
        ));
    }
    let stderr = tokio::time::timeout(CAPTURE_DRAIN_TIMEOUT, &mut stderr_task).await;
    if stderr.is_err() {
        let _ = guard.terminate().await;
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "stderr capture did not drain after process exit",
        ));
    }
    let stdout = stdout
        .expect("stdout timeout checked")
        .map_err(|error| io::Error::other(format!("stdout capture failed: {error}")))??;
    let stderr = stderr
        .expect("stderr timeout checked")
        .map_err(|error| io::Error::other(format!("stderr capture failed: {error}")))??;
    Ok((stdout, stderr))
}

fn command_for_plan(plan: &super::sandbox::SandboxPlan) -> io::Result<(Child, ProcessTreeGuard)> {
    #[cfg(windows)]
    let job = windows_job::WindowsJobObject::new()?;

    let mut command = Command::new(&plan.program);
    configure_sandboxed_command(&mut command, plan);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut child = command.spawn()?;

    #[cfg(windows)]
    {
        if let Err(error) = job.assign_child(&child) {
            let _ = child.start_kill();
            return Err(error);
        }
        Ok((
            child,
            ProcessTreeGuard {
                job: Some(Arc::new(job)),
            },
        ))
    }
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
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Pass cmd.exe `/D /S /C` with raw_arg so embedded quotes in the
        // command string are not mangled by MSVC argument escaping.
        if plan.args.len() >= 2 && plan.args[plan.args.len() - 2].eq_ignore_ascii_case("/C") {
            let split = plan.args.len() - 1;
            command.args(&plan.args[..split]);
            command.raw_arg(format!("\"{}\"", plan.args[split]));
        } else {
            command.args(&plan.args);
        }
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        command.args(&plan.args);
    }
    command.current_dir(&plan.cwd);
    command.env_clear();
    for (key, value) in safe_environment(plan) {
        command.env(key, value);
    }
    #[cfg(unix)]
    {
        command.process_group(0);
    }
}

fn safe_environment(plan: &super::sandbox::SandboxPlan) -> Vec<(String, String)> {
    #[cfg(windows)]
    {
        let _ = plan;
        scrub_windows_environment(env::vars())
    }
    #[cfg(not(windows))]
    {
        scrub_environment(plan, env::vars())
    }
}

#[cfg(any(windows, test))]
const WINDOWS_ENV_ALLOWLIST: &[&str] = &[
    "SYSTEMROOT",
    "COMSPEC",
    "WINDIR",
    "PATH",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERNAME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
];

/// Windows-safe environment allowlist scrubber. Matches variable names
/// case-insensitively, preserves only safe baseline Windows/toolchain vars,
/// and never leaks API keys, tokens, or `KEPIK_HOME`.
#[cfg(any(windows, test))]
pub(crate) fn scrub_windows_environment(
    source: impl IntoIterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    let mut upper_map: HashMap<String, String> = HashMap::new();
    for (key, value) in source {
        let upper = key.to_ascii_uppercase();
        upper_map.entry(upper).or_insert(value);
    }
    WINDOWS_ENV_ALLOWLIST
        .iter()
        .filter_map(|key| {
            let value = upper_map.get(*key)?;
            if value.is_empty() || pattern_secret_probe(value) || denied_env_key(key) {
                return None;
            }
            Some(((*key).into(), value.clone()))
        })
        .collect()
}

/// CAP-03 (py_env_unscrubbed_vs_exec): the SINGLE shared environment policy
/// for every process-like tool child. `exec`/`proc` spawn through
/// `command_for_plan` (env_clear + this allowlist); the future `py` port MUST
/// route through the same constructor — an inherited-env spawn is the defect
/// the Python oracle still has (kern/syscalls.py:2040 vs :1372-1402).
#[cfg(any(not(windows), test))]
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

fn denied_env_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    key == "GITHUB_TOKEN"
        || key == "GH_TOKEN"
        || key == "SSH_AUTH_SOCK"
        || key.ends_with("_TOKEN")
        || key.ends_with("_SECRET")
        || key.ends_with("_KEY")
}

async fn capture_stream<R>(mut reader: R) -> io::Result<CapturedStream>
where
    R: AsyncRead + Unpin,
{
    let mut bytes = Vec::new();
    let mut buffer = vec![0; READ_CHUNK_BYTES];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let remaining = MAX_ARTIFACT_BYTES.saturating_sub(bytes.len());
        if remaining > 0 {
            bytes.extend_from_slice(&buffer[..read.min(remaining)]);
        }
        if read > remaining {
            truncated = true;
        }
    }
    Ok(CapturedStream { bytes, truncated })
}

fn resolve_cited_paths(root: &Path, paths: &[String]) -> io::Result<Vec<PathBuf>> {
    let capability = PathCapability::workspace(root, Access::ReadWrite)?;
    let mut resolved = Vec::new();
    for path in paths {
        if path.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cited path must be non-empty",
            ));
        }
        let candidate = match capability.resolve_existing_absolute_in_root(path) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                capability.resolve_create_absolute_in_root(path)?
            }
            Err(error) => return Err(error),
        };
        if !resolved.iter().any(|existing| existing == &candidate) {
            resolved.push(candidate);
        }
    }
    Ok(resolved)
}

fn capture_initial_evidence(paths: &[PathBuf]) -> io::Result<Vec<PathEvidence>> {
    paths
        .iter()
        .map(|path| match capture_signature(path) {
            Ok(signature) => Ok(PathEvidence {
                path: path.to_string_lossy().into_owned(),
                before: signature,
                after: None,
                changed: None,
                error: None,
            }),
            Err(error) => Ok(PathEvidence {
                path: path.to_string_lossy().into_owned(),
                before: None,
                after: None,
                changed: None,
                error: Some(error.to_string()),
            }),
        })
        .collect()
}

fn capture_final_evidence(paths: &[PathBuf], initial: &[PathEvidence]) -> Vec<PathEvidence> {
    paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let mut evidence = initial.get(index).cloned().unwrap_or(PathEvidence {
                path: path.to_string_lossy().into_owned(),
                before: None,
                after: None,
                changed: None,
                error: None,
            });
            match capture_signature(path) {
                Ok(after) => {
                    evidence.changed = Some(evidence.before != after);
                    evidence.after = after;
                }
                Err(error) => evidence.error = Some(error.to_string()),
            }
            evidence
        })
        .collect()
}

fn capture_signature(path: &Path) -> io::Result<Option<FileSignature>> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Ok(Some(FileSignature {
            path: path.to_string_lossy().into_owned(),
            size: metadata.len(),
            modified_ns: modified_ns(&metadata),
            sha256: None,
            hash_truncated: false,
        }));
    }
    let mut file = fs::File::open(path)?;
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
        path: path.to_string_lossy().into_owned(),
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
            Some(
                "no cited path probe was provided; a clean exit is not proof that no effect landed"
                    .into(),
            ),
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
                "not every cited path probe confirmed a change; a clean exit is not proof that no effect landed outside the cited paths"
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
            Some(
                "no cited path probe was provided; cancellation is not proof that no effect landed"
                    .into(),
            ),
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

fn snapshot_for_outcome(
    handle: &str,
    generation: u64,
    output_path: &Path,
    path_evidence: &[PathEvidence],
    outcome: &ProcessOutcome,
) -> ProcessHandleSnapshot {
    ProcessHandleSnapshot {
        handle: handle.to_owned(),
        generation,
        status: outcome.classify_status().to_owned(),
        pid: None,
        process_group_id: None,
        starttime_ticks: None,
        output_path: output_path.to_string_lossy().into_owned(),
        exit_code: outcome.exit_code,
        cancelled: outcome.cancelled,
        timed_out: outcome.timed_out,
        postcondition: Some(outcome.postcondition),
        postcondition_reason: outcome.postcondition_reason.clone(),
        output_truncated: false,
        benign_exit: outcome.benign_exit,
        orphaned: false,
        path_evidence: path_evidence.to_vec(),
    }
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
    let result = unsafe { libc::kill(pid as i32, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    windows_job::pid_is_alive(pid)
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

#[derive(Debug)]
struct CapturedStream {
    bytes: Vec<u8>,
    truncated: bool,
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

fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn spill_marker(pointer: Option<&SpillPointer<'_>>) -> String {
    let Some(pointer) = pointer else {
        return "\n[... output truncated; full artifact retained on disk ...]\n".into();
    };
    let path = pointer.path.to_string_lossy();
    let quoted = shell_single_quote(&path);
    let cap_note = if pointer.artifact_capped {
        " (artifact itself capped at 16 MiB; output beyond that is lost)"
    } else {
        ""
    };
    format!(
        "\n[... output truncated; full output retained at {path}{cap_note}; retrieve without re-running the command: exec cat {quoted} (whole file), exec sed -n '1,200p' {quoted} (line window), or exec wc -c {quoted} (size) ...]\n"
    )
}

fn bounded_excerpt_with_limit(
    text: &str,
    max_chars: usize,
    spill: Option<&SpillPointer<'_>>,
) -> String {
    // F.3 output truth: the excerpt is the raw output, bounded only by length.
    // Secret removal happens once at the serving boundary, not here.
    let chars = text.chars().collect::<Vec<_>>();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let head = EXCERPT_HEAD_CHARS.min(max_chars);
    let tail = EXCERPT_TAIL_CHARS.min(max_chars.saturating_sub(head));
    let mut excerpt = chars[..head].iter().collect::<String>();
    excerpt.push_str(&spill_marker(spill));
    if tail > 0 {
        excerpt.extend(chars[chars.len() - tail..].iter());
    }
    excerpt
}

fn is_benign_exit_command(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let first = words
        .next()
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .unwrap_or_default();
    matches!(first, "grep" | "rg" | "find" | "diff" | "test" | "[")
        || (first == "git" && matches!(words.next(), Some("diff" | "grep")))
}

fn render_live_output(process: &BackgroundProcess) -> String {
    let output = process.output.lock().expect("process output lock poisoned");
    render_live_output_locked(&output)
}

fn render_live_output_locked(output: &LiveOutput) -> String {
    // F.3 output truth: live render is raw; serving redaction applies once when
    // the proc logs ToolResult is served.
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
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
}

impl ProcessOutcome {
    pub fn classify_status(&self) -> &'static str {
        if self.cancelled {
            match self.postcondition {
                Postcondition::NotLanded => "aborted",
                Postcondition::Landed | Postcondition::Unknown => "uncertain",
            }
        } else if self.benign_exit {
            "benign_no_match"
        } else if self.postcondition == Postcondition::Unknown {
            "uncertain"
        } else if self.exit_code == Some(0) {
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
    use std::time::Duration;
    use tempfile::tempdir;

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
    fn uncertain_postcondition_never_reports_success_after_cancel() {
        let outcome = ProcessOutcome {
            exit_code: None,
            cancelled: true,
            timed_out: false,
            postcondition: Postcondition::Unknown,
            postcondition_reason: None,
            output_path: None,
            benign_exit: false,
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
        assert_eq!(run.outcome.classify_status(), "uncertain");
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
        // A clean exit without a cited-path probe is observable output, not a
        // landed-effect claim: the status is uncertain, never success.
        assert_eq!(run.outcome.classify_status(), "uncertain");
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
        assert_eq!(terminal.status, "uncertain");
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
        assert_eq!(terminal.status, "uncertain");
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

    #[test]
    fn windows_env_scrubber_strips_secrets_and_kepik_home_while_preserving_baseline() {
        let source = vec![
            (
                "Path".to_string(),
                r"C:\Windows\System32;C:\Tools".to_string(),
            ),
            ("SystemRoot".to_string(), r"C:\Windows".to_string()),
            (
                "ComSpec".to_string(),
                r"C:\Windows\System32\cmd.exe".to_string(),
            ),
            ("WINDIR".to_string(), r"C:\Windows".to_string()),
            ("PATHEXT".to_string(), ".COM;.EXE;.BAT;.CMD".to_string()),
            (
                "TEMP".to_string(),
                r"C:\Users\Dysis\AppData\Local\Temp".to_string(),
            ),
            (
                "TMP".to_string(),
                r"C:\Users\Dysis\AppData\Local\Temp".to_string(),
            ),
            ("USERNAME".to_string(), "Dysis".to_string()),
            ("USERPROFILE".to_string(), r"C:\Users\Dysis".to_string()),
            ("HOMEDRIVE".to_string(), "C:".to_string()),
            ("HOMEPATH".to_string(), r"\Users\Dysis".to_string()),
            (
                "CARGO_HOME".to_string(),
                r"C:\Users\Dysis\.cargo".to_string(),
            ),
            (
                "RUSTUP_HOME".to_string(),
                r"C:\Users\Dysis\.rustup".to_string(),
            ),
            ("NUMBER_OF_PROCESSORS".to_string(), "16".to_string()),
            ("PROCESSOR_ARCHITECTURE".to_string(), "AMD64".to_string()),
            ("OS".to_string(), "Windows_NT".to_string()),
            (
                "OPENAI_API_KEY".to_string(),
                "sk-openai-secret-1234567890".to_string(),
            ),
            (
                "ANTHROPIC_API_KEY".to_string(),
                "sk-ant-secret-1234567890".to_string(),
            ),
            (
                "GEMINI_API_KEY".to_string(),
                "AIzaSyFakeSecretKey123456789".to_string(),
            ),
            (
                "KEPIK_API_KEY".to_string(),
                "sk-kepik-secret-1234567890".to_string(),
            ),
            ("GH_TOKEN".to_string(), "ghp_abcdefghijklmnop".to_string()),
            (
                "GITHUB_TOKEN".to_string(),
                "ghp_1234567890abcdef".to_string(),
            ),
            (
                "KEPIK_HOME".to_string(),
                r"C:\Users\Dysis\.kern".to_string(),
            ),
            ("UNLISTED_CUSTOM".to_string(), "should-not-leak".to_string()),
        ];
        let scrubbed: HashMap<String, String> =
            scrub_windows_environment(source).into_iter().collect();
        assert_eq!(
            scrubbed.get("PATH").map(String::as_str),
            Some(r"C:\Windows\System32;C:\Tools")
        );
        assert_eq!(
            scrubbed.get("SYSTEMROOT").map(String::as_str),
            Some(r"C:\Windows")
        );
        assert_eq!(
            scrubbed.get("COMSPEC").map(String::as_str),
            Some(r"C:\Windows\System32\cmd.exe")
        );
        assert_eq!(
            scrubbed.get("CARGO_HOME").map(String::as_str),
            Some(r"C:\Users\Dysis\.cargo")
        );
        assert_eq!(scrubbed.get("OS").map(String::as_str), Some("Windows_NT"));
        for forbidden in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "KEPIK_API_KEY",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "KEPIK_HOME",
            "UNLISTED_CUSTOM",
        ] {
            assert!(
                !scrubbed.contains_key(forbidden),
                "{forbidden} must be stripped from Windows exec env"
            );
        }
    }
}

//! Persistent worker protocol primitives.
//!
//! This module is inert until an owner constructs a `WorkerConnection` around
//! worker-owned streams. It does not spawn workers or wire them into the daemon.
//! The host must construct the connection only after independently establishing
//! the sandbox and the explicit capability boundary.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::process::configure_sandboxed_command;
use super::sandbox::{NetworkMode, SandboxConfig};

/// Maximum encoded JSON frame. Oversized frames fail closed before allocation.
pub const MAX_WORKER_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Capabilities a persistent worker could request. No capability is implied by
/// the protocol itself; a host must grant each explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerCapability {
    ReadWorkspace,
    WriteWorkspace,
    Network,
}

/// An immutable per-connection capability boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerBoundary {
    granted: Vec<WorkerCapability>,
}

impl WorkerBoundary {
    pub fn new(granted: impl IntoIterator<Item = WorkerCapability>) -> Self {
        let mut granted = granted.into_iter().collect::<Vec<_>>();
        granted.sort_by_key(|capability| *capability as u8);
        granted.dedup();
        Self { granted }
    }

    pub fn granted(&self) -> &[WorkerCapability] {
        &self.granted
    }

    pub fn authorize(&self, required: &[WorkerCapability]) -> io::Result<()> {
        if let Some(missing) = required
            .iter()
            .find(|capability| !self.granted.contains(capability))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("worker capability is not granted: {missing:?}"),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkerRequestKind {
    Call { method: String, payload: Value },
    Health,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerRequest {
    pub id: u64,
    pub kind: WorkerRequestKind,
}

impl WorkerRequest {
    pub fn call(id: u64, method: impl Into<String>, payload: Value) -> Self {
        Self {
            id,
            kind: WorkerRequestKind::Call {
                method: method.into(),
                payload,
            },
        }
    }

    pub fn health(id: u64) -> Self {
        Self {
            id,
            kind: WorkerRequestKind::Health,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerHealth {
    Ready,
    Busy,
    Degraded,
    Stopping,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkerResponseKind {
    Result { payload: Value },
    Health { health: WorkerHealth },
    Error { code: String, message: String },
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerResponse {
    pub id: u64,
    pub kind: WorkerResponseKind,
}

/// Consecutive-failure restart policy. Backoff is deterministic, capped, and
/// has no implicit retry: callers decide whether a failure is restartable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerRestartPolicy {
    pub max_restarts: u32,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl WorkerRestartPolicy {
    /// Returns the delay for a 1-based restart attempt, or `None` once the
    /// restart budget is exhausted or invalid policy bounds are supplied.
    pub fn delay_for_restart(self, restart_number: u32) -> Option<Duration> {
        if restart_number == 0
            || restart_number > self.max_restarts
            || self.initial_backoff.is_zero()
            || self.max_backoff < self.initial_backoff
        {
            return None;
        }
        let multiplier = 1u32.checked_shl(restart_number.saturating_sub(1))?;
        Some(
            self.initial_backoff
                .saturating_mul(multiplier)
                .min(self.max_backoff),
        )
    }
}

/// One persistent, sequential request/response connection. The connection is
/// deliberately transport-agnostic; construction requires streams supplied by
/// the owner, but does not start a process or grant capabilities itself.
pub struct WorkerConnection<R, W> {
    reader: R,
    writer: W,
    boundary: WorkerBoundary,
}

impl<R, W> WorkerConnection<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    pub fn new(reader: R, writer: W, boundary: WorkerBoundary) -> Self {
        Self {
            reader,
            writer,
            boundary,
        }
    }

    pub fn boundary(&self) -> &WorkerBoundary {
        &self.boundary
    }

    pub async fn request(
        &mut self,
        request: &WorkerRequest,
        required: &[WorkerCapability],
    ) -> io::Result<WorkerResponse> {
        self.boundary.authorize(required)?;
        write_frame(&mut self.writer, request).await?;
        let response: WorkerResponse = read_frame(&mut self.reader).await?;
        if response.id != request.id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "worker response id {} does not match request id {}",
                    response.id, request.id
                ),
            ));
        }
        Ok(response)
    }
}

pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let encoded = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if encoded.len() > MAX_WORKER_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "worker frame exceeds maximum size",
        ));
    }
    let length = u32::try_from(encoded.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "worker frame length overflows u32",
        )
    })?;
    writer.write_all(&length.to_be_bytes()).await?;
    writer.write_all(&encoded).await?;
    writer.flush().await
}

pub async fn read_frame<R, T>(reader: &mut R) -> io::Result<T>
where
    R: AsyncRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut prefix = [0u8; 4];
    reader.read_exact(&mut prefix).await?;
    let length = u32::from_be_bytes(prefix) as usize;
    if length == 0 || length > MAX_WORKER_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "worker frame length is invalid or exceeds maximum size",
        ));
    }
    let mut encoded = vec![0; length];
    reader.read_exact(&mut encoded).await?;
    serde_json::from_slice(&encoded)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// A persistent worker child process. Construction plans the command through
/// the shared sandbox and the shared environment/process-group constructor, so
/// a worker cannot drift from the `exec`/`proc` containment policy.
pub struct WorkerProcess {
    child: Child,
    stdout: ChildStdout,
    stdin: ChildStdin,
    boundary: WorkerBoundary,
}

impl WorkerProcess {
    pub async fn spawn(
        sandbox: &SandboxConfig,
        command: &str,
        network: NetworkMode,
        boundary: WorkerBoundary,
    ) -> io::Result<Self> {
        let plan = sandbox.plan_shell_with_network(command, network)?;
        let mut command = Command::new(&plan.program);
        configure_sandboxed_command(&mut command, &plan);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("worker has no stdin pipe"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("worker has no stdout pipe"))?;
        Ok(Self {
            child,
            stdout,
            stdin,
            boundary,
        })
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    pub async fn is_running(&mut self) -> io::Result<bool> {
        Ok(self.child.try_wait()?.is_none())
    }

    pub async fn request(
        &mut self,
        request: &WorkerRequest,
        required: &[WorkerCapability],
    ) -> io::Result<WorkerResponse> {
        self.boundary.authorize(required)?;
        write_frame(&mut self.stdin, request).await?;
        let response: WorkerResponse = read_frame(&mut self.stdout).await?;
        if response.id != request.id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "worker response id {} does not match request id {}",
                    response.id, request.id
                ),
            ));
        }
        Ok(response)
    }

    pub async fn terminate(&mut self) -> io::Result<()> {
        let pid = self.child.id();
        super::process::terminate_process_group_pid(pid).await?;
        let _ = self.child.wait().await;
        Ok(())
    }
}

/// A worker plus its restart budget. It is inert until `ensure_running` is
/// called, and a failed request is never retried automatically: the caller
/// decides whether re-issuing a request is safe for that effect.
pub struct WorkerSupervisor {
    sandbox: SandboxConfig,
    command: String,
    network: NetworkMode,
    boundary: WorkerBoundary,
    policy: WorkerRestartPolicy,
    process: Option<WorkerProcess>,
    restarts: u32,
    last_error: Option<String>,
}

impl WorkerSupervisor {
    pub fn new(
        sandbox: SandboxConfig,
        command: impl Into<String>,
        network: NetworkMode,
        boundary: WorkerBoundary,
        policy: WorkerRestartPolicy,
    ) -> Self {
        Self {
            sandbox,
            command: command.into(),
            network,
            boundary,
            policy,
            process: None,
            restarts: 0,
            last_error: None,
        }
    }

    pub fn boundary(&self) -> &WorkerBoundary {
        &self.boundary
    }

    pub fn restart_count(&self) -> u32 {
        self.restarts
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub async fn is_running(&mut self) -> io::Result<bool> {
        match self.process.as_mut() {
            Some(process) => process.is_running().await,
            None => Ok(false),
        }
    }

    pub async fn ensure_running(&mut self) -> io::Result<()> {
        if self.is_running().await? {
            return Ok(());
        }
        self.restart_once().await
    }

    async fn restart_once(&mut self) -> io::Result<()> {
        self.process = None;
        if self.restarts >= self.policy.max_restarts {
            let error = io::Error::other("worker restart budget exhausted");
            self.last_error = Some(error.to_string());
            return Err(error);
        }
        self.restarts += 1;
        if let Some(delay) = self.policy.delay_for_restart(self.restarts) {
            tokio::time::sleep(delay).await;
        }
        match WorkerProcess::spawn(
            &self.sandbox,
            &self.command,
            self.network,
            self.boundary.clone(),
        )
        .await
        {
            Ok(process) => {
                self.process = Some(process);
                self.last_error = None;
                Ok(())
            }
            Err(error) => {
                self.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    pub async fn request(
        &mut self,
        request: &WorkerRequest,
        required: &[WorkerCapability],
    ) -> io::Result<WorkerResponse> {
        self.ensure_running().await?;
        let process = self
            .process
            .as_mut()
            .expect("ensure_running guarantees a worker");
        match process.request(request, required).await {
            Ok(response) => Ok(response),
            Err(error) => {
                self.last_error = Some(error.to_string());
                // Drop the connection so the next call restarts the worker.
                // The failed request itself is never re-issued here.
                self.process = None;
                Err(error)
            }
        }
    }

    pub async fn health(&mut self, request_id: u64) -> io::Result<WorkerHealth> {
        let response = self
            .request(&WorkerRequest::health(request_id), &[])
            .await?;
        match response.kind {
            WorkerResponseKind::Health { health } => Ok(health),
            WorkerResponseKind::Error { code, message } => Err(io::Error::other(format!(
                "worker health failed ({code}): {message}"
            ))),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "worker health returned an unexpected response",
            )),
        }
    }

    pub async fn shutdown(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = process.terminate().await;
        }
    }
}

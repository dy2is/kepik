//! Daemon configuration and model-selection helpers.

use crate::wire::invalid;
use kepik_types::SessionSummary;
use std::ffi::OsString;
use std::io;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const BUILTIN_DEFAULT_MODEL: &str = "gemini-4-neon";
const DEFAULT_BIND: &str = "127.0.0.1:8791";
const DEFAULT_APPROVAL_TIMEOUT_S: u64 = 300;
const MIN_APPROVAL_TIMEOUT_S: u64 = 5;
const MAX_APPROVAL_TIMEOUT_S: u64 = 86_400;
const LEGACY_HOME_NAME: &str = ".kern";
const NATIVE_HOME_NAME: &str = ".kepik";

/// MCP stdio mounts are off by default and enabled only by an explicit
/// operator opt-in. This reason is reported to clients while they are off.
pub(crate) const MCP_DISABLED_REASON: &str =
    "MCP stdio mounts are disabled; set KEPIK_MCP_STDIO=1 to enable them";

/// Hard bound on the operator-selected DeepThink evidence list. The core
/// read-only controller reads exactly the named workspace-relative files —
/// never a directory scan, and never a fallback — so the selection is bounded
/// at both ends (count and per-name length).
pub(crate) const DEEPTHINK_EVIDENCE_FILES_MAX: usize = 32;
/// Hard bound on one operator-selected evidence file name, in bytes.
const DEEPTHINK_EVIDENCE_NAME_MAX: usize = 512;
/// Basenames that conventionally hold credentials or private keys. Even when
/// not hidden, these are refused: the evidence selection is for workspace
/// documents, not a credential or key store.
const DEEPTHINK_EVIDENCE_CREDENTIAL_NAMES: &[&str] = &[
    "credentials",
    "credentials.json",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "authorized_keys",
    "known_hosts",
];

/// Linux filesystem types that never qualify as a local writable effects workspace.
/// The list is a denylist on purpose: unknown types stay allowed, because a
/// false refusal of a legitimate local filesystem is worse than accepting an
/// unusual one, and the startup path still proves writability by writing a
/// probe file.
const NETWORK_FILESYSTEM_TYPES: &[&str] = &[
    "9p",
    "afs",
    "ceph",
    "cifs",
    "davfs",
    "davfs2",
    "fuse.glusterfs",
    "fuse.rclone",
    "fuse.s3fs",
    "fuse.sshfs",
    "gfs2",
    "glusterfs",
    "lustre",
    "ncpfs",
    "nfs",
    "nfs4",
    "smb3",
    "smbfs",
    "sshfs",
];

/// Explicit effects posture selected at startup.
///
/// `Off` is the daemon default. `Staged` is the narrow write/edit posture:
/// read/write/edit only, approval per effect, inside a dedicated disposable
/// workspace. `Project` is the 2026-12-10 user decision: read/write/edit
/// inside the session workspace (the directory Kepik was opened in), with no
/// per-write approval; exec, network, and paths outside the workspace stay
/// refused, and every effect keeps its durable receipts. `On` is parsed so the
/// refusal is explicit rather than an "unknown value" error, but it is always
/// refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EffectsPosture {
    Off,
    Staged,
    Project,
    /// Relative paths and command cwd stay in the launch project. A separate
    /// operator choice can extend Windows MXC to other local folders.
    Machine,
    On,
}

impl EffectsPosture {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Staged => "staged",
            Self::Project => "project",
            Self::Machine => "machine",
            Self::On => "on",
        }
    }

    /// Whether this posture installs a workspace mutation host at all.
    pub(crate) const fn is_mutating(self) -> bool {
        matches!(self, Self::Staged | Self::Project | Self::Machine)
    }

    fn parse(value: &str) -> io::Result<Self> {
        match value {
            "off" => Ok(Self::Off),
            "staged" => Ok(Self::Staged),
            "project" => Ok(Self::Project),
            "machine" => Ok(Self::Machine),
            "on" => Ok(Self::On),
            other => Err(invalid_startup(format!(
                "KEPIK_EFFECTS must be one of off, staged, project, machine, on; got {other:?}"
            ))),
        }
    }
}

/// Tool posture selected at startup.
///
/// `ReadOnly` is the default: the daemon advertises and executes `read` only.
/// `Off` keeps the legacy rejecting host for conservative runs and bisection.
/// There is no value that widens the effect families; staged `write`/`edit`
/// is a separate posture (`KEPIK_EFFECTS=staged`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolsPosture {
    ReadOnly,
    Off,
}

impl ToolsPosture {
    fn parse(value: &str) -> io::Result<Self> {
        match value {
            "read" | "read-only" | "readonly" => Ok(Self::ReadOnly),
            "off" | "none" => Ok(Self::Off),
            other => Err(invalid_startup(format!(
                "KEPIK_TOOLS must be one of read, off; got {other:?}"
            ))),
        }
    }
}

/// Explicit DeepThink vNext effort / compute depth tier (`D0`–`D3`).
///
/// Mirrors the authoritative DeepThink vNext depth router:
/// - `D0`: direct / minimal compute (bypass heavy exploration)
/// - `D1`: low / single-pass verification
/// - `D2`: medium / structured divergence & falsification
/// - `D3`: high / full CRAF + differential probe compute
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeepThinkEffort {
    #[default]
    D0,
    D1,
    D2,
    D3,
}

impl DeepThinkEffort {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::D0 => "D0",
            Self::D1 => "D1",
            Self::D2 => "D2",
            Self::D3 => "D3",
        }
    }

    pub fn parse(value: &str) -> io::Result<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "D0" | "0" => Ok(Self::D0),
            "D1" | "1" => Ok(Self::D1),
            "D2" | "2" => Ok(Self::D2),
            "D3" | "3" => Ok(Self::D3),
            _ => Err(invalid_startup(
                "KEPIK_DEEPTHINK_EFFORT must be one of D0, D1, D2, D3",
            )),
        }
    }
}

/// Resolve startup-only environment values before constructing the daemon.
///
/// This is deliberately strict: a daemon with an ambiguous state path or a
/// malformed bind address must fail before creating directories or opening a
/// socket. The legacy `~/.kern` tree is never a valid native state root.
#[derive(Debug, Clone)]
pub(crate) struct StartupConfig {
    pub kepik_home: PathBuf,
    pub bind: String,
    pub read_only_slice: bool,
    pub effects: EffectsPosture,
    pub effects_workspace: Option<PathBuf>,
    pub deepthink_enabled: bool,
    pub deepthink_effort: DeepThinkEffort,
    pub scratch_root: Option<PathBuf>,
    /// Explicitly opt in to the core read-only DeepThink controller, which
    /// replaces the daemon's live telemetry shim with the core five-phase
    /// controller. DEFAULT `false`: with DeepThink merely enabled, the daemon
    /// keeps its existing routing and evidence behavior.
    pub deepthink_controller: bool,
    deepthink_evidence_workspace: Option<DeepThinkEvidenceWorkspace>,
    /// Operator-selected, workspace-relative evidence files for the controller.
    /// The controller reads exactly these files and never scans a directory or
    /// falls back to one; a controller turn with an empty selection fails
    /// closed before any provider call. DEFAULT empty.
    pub deepthink_evidence_files: Vec<String>,
    pub approval_timeout: Duration,
    /// Network mode resolved once from `KEPIK_EXEC_NET` at startup.
    pub sandbox_exec_net: kepik_core::NetworkMode,
    /// Snapshot of platform sandbox availability at startup.
    pub sandbox_status: kepik_core::SandboxStatus,
    /// `true` unless `KEPIK_MCP_STDIO` explicitly opts in to stdio servers
    /// (sandboxed on Unix; direct and unsandboxed on Windows). Absent or a
    /// false value preserves the default quarantine; an invalid value is a
    /// startup error.
    pub mcp_disabled: bool,
}

impl StartupConfig {
    #[cfg(test)]
    pub(crate) fn from_environment(
        kepik_home: Option<OsString>,
        home: Option<OsString>,
        bind: Option<OsString>,
        read_only_slice: Option<OsString>,
        effects: Option<OsString>,
        effects_workspace: Option<OsString>,
        mcp_stdio: Option<OsString>,
    ) -> io::Result<Self> {
        Self::from_environment_with_deepthink(
            kepik_home,
            home,
            bind,
            read_only_slice,
            effects,
            effects_workspace,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            mcp_stdio,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_environment_with_deepthink(
        kepik_home: Option<OsString>,
        home: Option<OsString>,
        bind: Option<OsString>,
        read_only_slice: Option<OsString>,
        effects: Option<OsString>,
        effects_workspace: Option<OsString>,
        deepthink_enabled: Option<OsString>,
        deepthink_effort: Option<OsString>,
        scratch_root: Option<OsString>,
        deepthink_controller: Option<OsString>,
        deepthink_evidence_workspace: Option<OsString>,
        deepthink_evidence_files: Option<OsString>,
        approval_timeout_s: Option<OsString>,
        exec_net: Option<OsString>,
        tools: Option<OsString>,
        mcp_stdio: Option<OsString>,
    ) -> io::Result<Self> {
        let home = home.map(PathBuf::from);
        let kepik_home = match kepik_home {
            Some(value) => absolute_path("KEPIK_HOME", PathBuf::from(value))?,
            None => {
                let home = home
                    .as_ref()
                    .ok_or_else(|| invalid_startup("HOME is required when KEPIK_HOME is unset"))?;
                absolute_path("HOME", home.clone())?.join(NATIVE_HOME_NAME)
            }
        };
        let legacy_home = match home.as_deref().filter(|path| path.is_absolute()) {
            Some(home) => match std::fs::canonicalize(home.join(LEGACY_HOME_NAME)) {
                Ok(path) => Some(path),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(unsafe_startup_path(error)),
            },
            None => None,
        };
        let check = |path: &Path| reject_legacy_home(path, legacy_home.as_deref());
        let kepik_home = resolve_startup_path(&kepik_home, check)?;
        for name in ["sessions", "settings.json"] {
            resolve_startup_path(&kepik_home.join(name), check)?;
        }

        let bind = bind
            .map(|value| os_string_to_string("KEPIK_DAEMON_BIND", value))
            .transpose()?
            .unwrap_or_else(|| DEFAULT_BIND.to_owned());
        let address = bind.parse::<SocketAddr>().map_err(|error| {
            invalid_startup(format!(
                "KEPIK_DAEMON_BIND is not a valid socket address: {error}"
            ))
        })?;
        if !address.ip().is_loopback() {
            return Err(invalid_startup(
                "KEPIK_DAEMON_BIND must use a loopback address",
            ));
        }

        // `KEPIK_READ_ONLY_SLICE` is the legacy spelling; `KEPIK_TOOLS` is the
        // current one. The default is read-only tools: the daemon advertises
        // and executes `read` only. `KEPIK_TOOLS=off` (or the legacy
        // `KEPIK_READ_ONLY_SLICE=0`) restores the rejecting host.
        let explicit_read_only = match read_only_slice {
            None => None,
            Some(value) => match os_string_to_string("KEPIK_READ_ONLY_SLICE", value)?.as_str() {
                "0" => Some(false),
                "1" => Some(true),
                _ => return Err(invalid_startup("KEPIK_READ_ONLY_SLICE must be 0 or 1")),
            },
        };
        let tools = match tools {
            Some(value) => ToolsPosture::parse(&os_string_to_string("KEPIK_TOOLS", value)?)?,
            None => ToolsPosture::ReadOnly,
        };

        let effects = match effects {
            None => EffectsPosture::Off,
            Some(value) => EffectsPosture::parse(&os_string_to_string("KEPIK_EFFECTS", value)?)?,
        };
        if effects == EffectsPosture::On {
            return Err(invalid_startup(
                "KEPIK_EFFECTS=on is refused: the supported postures are off, staged (a dedicated disposable workspace, approval per write/edit), and project (the launch directory, no per-write approval); project commands require an isolated sandbox",
            ));
        }
        let effects_workspace = match effects {
            EffectsPosture::Off => {
                if effects_workspace.is_some() {
                    return Err(invalid_startup(
                        "KEPIK_EFFECTS_WORKSPACE requires KEPIK_EFFECTS=staged",
                    ));
                }
                None
            }
            EffectsPosture::Staged => {
                let raw = effects_workspace.ok_or_else(|| {
                    invalid_startup(
                        "KEPIK_EFFECTS=staged requires an explicit KEPIK_EFFECTS_WORKSPACE",
                    )
                })?;
                Some(absolute_path(
                    "KEPIK_EFFECTS_WORKSPACE",
                    PathBuf::from(raw),
                )?)
            }
            EffectsPosture::Project => {
                if effects_workspace.is_some() {
                    return Err(invalid_startup(
                        "KEPIK_EFFECTS_WORKSPACE is not used by KEPIK_EFFECTS=project: the project posture grants the session workspace (the directory Kepik is opened in)",
                    ));
                }
                None
            }
            EffectsPosture::Machine => {
                if effects_workspace.is_some() {
                    return Err(invalid_startup(
                        "KEPIK_EFFECTS_WORKSPACE is not used by KEPIK_EFFECTS=machine: the machine posture uses the launch directory and permits explicit absolute paths",
                    ));
                }
                None
            }
            EffectsPosture::On => unreachable!("on is refused above"),
        };
        // Both mutating postures own the tool scope (read/write/edit); they
        // already enable read, so a contradictory read-only request or a
        // disabled tool posture is refused instead of silently resolved.
        if effects.is_mutating() {
            if explicit_read_only == Some(true) {
                return Err(invalid_startup(format!(
                    "KEPIK_READ_ONLY_SLICE=1 cannot be combined with KEPIK_EFFECTS={}; the {} posture already enables read",
                    effects.as_str(),
                    effects.as_str()
                )));
            }
            if tools == ToolsPosture::Off {
                return Err(invalid_startup(format!(
                    "KEPIK_TOOLS=off cannot be combined with KEPIK_EFFECTS={}; the {} posture already enables read",
                    effects.as_str(),
                    effects.as_str()
                )));
            }
        }
        // Mutating postures own the tool scope (read/write/edit); otherwise the
        // selected tool posture decides whether read is live.
        let read_only_slice =
            !effects.is_mutating() && explicit_read_only.unwrap_or(tools == ToolsPosture::ReadOnly);

        let deepthink_enabled = match deepthink_enabled {
            None => false,
            Some(value) => parse_bool_flag("KEPIK_DEEPTHINK", value)?,
        };
        let deepthink_effort = match deepthink_effort {
            None => DeepThinkEffort::D0,
            Some(value) => {
                DeepThinkEffort::parse(&os_string_to_string("KEPIK_DEEPTHINK_EFFORT", value)?)?
            }
        };
        let scratch_root = match scratch_root {
            None => None,
            Some(value) => {
                let raw = absolute_path("KEPIK_DEEPTHINK_SCRATCH_ROOT", PathBuf::from(value))?;
                Some(resolve_scratch_root(
                    &raw,
                    home.as_deref(),
                    legacy_home.as_deref(),
                )?)
            }
        };

        let deepthink_controller = match deepthink_controller {
            None => false,
            Some(value) => parse_bool_flag("KEPIK_DEEPTHINK_CONTROLLER", value)?,
        };
        if deepthink_controller && !deepthink_enabled {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_CONTROLLER=1 requires KEPIK_DEEPTHINK=1",
            ));
        }
        if deepthink_controller && scratch_root.is_none() {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_CONTROLLER=1 requires KEPIK_DEEPTHINK_SCRATCH_ROOT to name an isolated directory",
            ));
        }
        let deepthink_evidence_files = parse_deepthink_evidence_files(deepthink_evidence_files)?;
        // The controller reads exactly the operator-selected files; there is no
        // directory scan and no fallback. Startup therefore refuses a
        // controller opt-in with no evidence selection instead of admitting a
        // turn that could only fail closed later.
        if deepthink_controller && deepthink_evidence_files.is_empty() {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_CONTROLLER=1 requires KEPIK_DEEPTHINK_EVIDENCE_FILES to name at least one workspace-relative file",
            ));
        }
        if !deepthink_controller && !deepthink_evidence_files.is_empty() {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_EVIDENCE_FILES requires KEPIK_DEEPTHINK_CONTROLLER=1; evidence selection exists only for the read-only controller",
            ));
        }
        let deepthink_evidence_workspace = match (deepthink_controller, deepthink_evidence_workspace)
        {
            (true, Some(path)) => Some(DeepThinkEvidenceWorkspace::bind(
                Path::new(&path),
                &kepik_home,
                home.as_deref(),
                scratch_root.as_deref().expect("controller scratch root checked above"),
            )?),
            (true, None) => {
                return Err(invalid_startup(
                    "KEPIK_DEEPTHINK_CONTROLLER=1 requires an explicit KEPIK_DEEPTHINK_EVIDENCE_WORKSPACE",
                ))
            }
            (false, Some(_)) => {
                return Err(invalid_startup(
                    "KEPIK_DEEPTHINK_EVIDENCE_WORKSPACE requires KEPIK_DEEPTHINK_CONTROLLER=1",
                ))
            }
            (false, None) => None,
        };

        // Resolve and probe staged effects only after evidence isolation is
        // checked; the operator's staged path might also name scratch.
        let effects_workspace = effects_workspace
            .map(|path| resolve_effects_workspace(&path, &kepik_home, home.as_deref()))
            .transpose()?;

        let approval_timeout = parse_approval_timeout(approval_timeout_s)?;

        let sandbox_exec_net = resolve_exec_net(exec_net)?;
        let sandbox_status = snapshot_sandbox_status(sandbox_exec_net);
        // Explicit opt-in only: absent or a false value keeps the stdio
        // quarantine; an invalid value is a startup error, never a silent
        // disable or enable.
        let mcp_disabled = !parse_mcp_stdio_flag(mcp_stdio)?;

        Ok(Self {
            kepik_home,
            bind,
            read_only_slice,
            effects,
            effects_workspace,
            deepthink_enabled,
            deepthink_effort,
            scratch_root,
            deepthink_controller,
            deepthink_evidence_workspace,
            deepthink_evidence_files,
            approval_timeout,
            sandbox_exec_net,
            sandbox_status,
            mcp_disabled,
        })
    }
}

/// Parse the operator's network ceiling once. Invalid values and unsupported
/// allowlists are startup errors, never implicit grants or silent downgrades.
fn resolve_exec_net(value: Option<OsString>) -> io::Result<kepik_core::NetworkMode> {
    let mode = kepik_core::NetworkMode::parse(
        value
            .as_deref()
            .map(|raw| {
                raw.to_str()
                    .ok_or_else(|| invalid_startup("KEPIK_EXEC_NET must contain valid UTF-8"))
            })
            .transpose()?,
    )
    .map_err(|_| {
        invalid_startup(format!(
            "KEPIK_EXEC_NET is invalid: {}",
            raw_exec_net_reason(value.as_deref())
        ))
    })?;
    match mode {
        kepik_core::NetworkMode::Allow => Err(invalid_startup(
            "KEPIK_EXEC_NET=allow is refused: host-allowlisted networking has no enforcement backend, so the requested mode cannot be enforced",
        )),
        other => Ok(other),
    }
}

/// Human-readable reason for an unusable `KEPIK_EXEC_NET` value.
fn raw_exec_net_reason(value: Option<&std::ffi::OsStr>) -> String {
    match value {
        None => "unknown value; expected isolated, allow, or full".to_owned(),
        Some(raw) => match raw.to_str() {
            Some(text) => format!("{text:?} is not one of isolated, allow, or full"),
            None => "value is not valid Unicode".to_owned(),
        },
    }
}

/// Snapshot the bubblewrap backend at startup.
///
/// This is a binary-presence probe only, exactly like the capability report
/// used to perform: presence is not a namespace/platform qualification. The
/// snapshot is frozen in the config so the capability report never re-reads
/// the environment and can only report what startup actually observed.
#[cfg(windows)]
fn snapshot_sandbox_status(mode: kepik_core::NetworkMode) -> kepik_core::SandboxStatus {
    kepik_core::SandboxStatus::windows_for_mode(mode)
}

#[cfg(not(windows))]
fn snapshot_sandbox_status(_mode: kepik_core::NetworkMode) -> kepik_core::SandboxStatus {
    let bwrap = std::env::var_os("KEPIK_BWRAP")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("PATH").and_then(|path| {
                std::env::split_paths(&path)
                    .map(|directory| directory.join("bwrap"))
                    .find(|candidate| candidate.is_file())
            })
        });
    kepik_core::SandboxStatus::for_bwrap(bwrap.as_deref())
}

/// Parse the operator's comma-separated DeepThink evidence selection.
///
/// Each entry must be a non-empty, bounded, workspace-relative file name:
/// absolute paths, parent traversal, hidden (dot-prefixed) components, and
/// credential-shaped basenames are refused here, before the controller can
/// ever open a file. The list is deduplicated and bounded by
/// [`DEEPTHINK_EVIDENCE_FILES_MAX`].
fn parse_deepthink_evidence_files(value: Option<OsString>) -> io::Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let raw = os_string_to_string("KEPIK_DEEPTHINK_EVIDENCE_FILES", value)?;
    let mut files = Vec::new();
    for entry in raw.split(',') {
        let name = entry.trim();
        if name.is_empty() {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_EVIDENCE_FILES must be a comma-separated list of non-empty workspace-relative file names",
            ));
        }
        validate_deepthink_evidence_name(name)?;
        if files.iter().any(|existing| existing == name) {
            continue;
        }
        if files.len() >= DEEPTHINK_EVIDENCE_FILES_MAX {
            return Err(invalid_startup(format!(
                "KEPIK_DEEPTHINK_EVIDENCE_FILES accepts at most {DEEPTHINK_EVIDENCE_FILES_MAX} files"
            )));
        }
        files.push(name.to_owned());
    }
    Ok(files)
}

/// Validate one operator-selected, workspace-relative evidence file name.
///
/// The controller opens exactly these names through the workspace capability,
/// so a name that could escape the workspace (absolute, `..`, root/prefix),
/// hide as a dotfile, name a credential store, or is otherwise unbounded is
/// refused here rather than only at read time.
pub(crate) fn validate_deepthink_evidence_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name.len() > DEEPTHINK_EVIDENCE_NAME_MAX || name.contains('\0') {
        return Err(invalid_startup(format!(
            "KEPIK_DEEPTHINK_EVIDENCE_FILES entry must be a non-empty workspace-relative path of at most {DEEPTHINK_EVIDENCE_NAME_MAX} bytes"
        )));
    }
    let candidate = Path::new(name);
    if candidate.is_absolute() {
        return Err(invalid_startup(
            "KEPIK_DEEPTHINK_EVIDENCE_FILES entry must be workspace-relative, not absolute",
        ));
    }
    for component in candidate.components() {
        let Component::Normal(part) = component else {
            match component {
                Component::CurDir => continue,
                _ => return Err(invalid_startup(
                    "KEPIK_DEEPTHINK_EVIDENCE_FILES entry must not traverse outside the workspace",
                )),
            }
        };
        // Hidden (dot-prefixed) components are exactly where the usual
        // credential stores live (`.env`, `.ssh/...`, `.aws/...`, `.git/...`).
        if part.to_string_lossy().starts_with('.') {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_EVIDENCE_FILES entry must not name a hidden (dot-prefixed) path",
            ));
        }
    }
    if let Some(basename) = candidate.file_name().and_then(|name| name.to_str()) {
        if DEEPTHINK_EVIDENCE_CREDENTIAL_NAMES.contains(&basename) {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_EVIDENCE_FILES entry is a credential or key file, not workspace evidence",
            ));
        }
    }
    Ok(())
}

/// The operator grants one workspace, not the right to resolve the same names
/// against any session directory. Keep the rooted reader open for the lifetime
/// of this grant; per-turn path checks never supply the read authority.
#[derive(Clone)]
struct DeepThinkEvidenceWorkspace {
    reader: Arc<kepik_core::FsTool>,
    home: PathBuf,
    // Verified against the descriptor held by `reader` before admitting any turn.
    identity: (u64, u64),
}

impl std::fmt::Debug for DeepThinkEvidenceWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeepThinkEvidenceWorkspace")
            .finish_non_exhaustive()
    }
}

impl DeepThinkEvidenceWorkspace {
    fn bind(
        workspace: &Path,
        kepik_home: &Path,
        home: Option<&Path>,
        scratch_root: &Path,
    ) -> io::Result<Self> {
        let home = home.filter(|path| path.is_absolute()).ok_or_else(|| {
            invalid_startup("an absolute HOME is required to verify DeepThink evidence isolation")
        })?;
        let root = absolute_path("KEPIK_DEEPTHINK_EVIDENCE_WORKSPACE", workspace.to_owned())?
            .canonicalize()
            .map_err(|_| invalid_startup("DeepThink evidence workspace could not be resolved"))?;
        let identity = evidence_workspace_identity(&root)?;
        ensure_deepthink_evidence_disjoint(&root, kepik_home, home, scratch_root)?;
        let reader = kepik_core::FsTool::new(&root)
            .map_err(|_| invalid_startup("DeepThink evidence workspace could not be opened"))?;
        verify_bound_evidence_workspace(&root, identity, &reader)?;
        Ok(Self {
            reader: Arc::new(reader),
            home: home.to_path_buf(),
            identity,
        })
    }

    fn for_session(
        &self,
        workspace: &Path,
        kepik_home: &Path,
        scratch_root: &Path,
    ) -> io::Result<Arc<kepik_core::FsTool>> {
        let session = workspace
            .canonicalize()
            .map_err(|_| invalid_startup("DeepThink session workspace could not be resolved"))?;
        let root = self.reader.workspace_root();
        if session.as_path() != root || evidence_workspace_identity(root)? != self.identity {
            return Err(invalid_startup(
                "DeepThink requires the session workspace to match the configured evidence workspace",
            ));
        }
        ensure_deepthink_evidence_disjoint(root, kepik_home, &self.home, scratch_root)?;
        Ok(Arc::clone(&self.reader))
    }
}

fn verify_bound_evidence_workspace(
    root: &Path,
    identity: (u64, u64),
    reader: &kepik_core::FsTool,
) -> io::Result<()> {
    let bound_identity = reader.bound_root_identity().map_err(|_| {
        invalid_startup("DeepThink evidence workspace handle identity could not be verified")
    })?;
    // Two pathname samples alone do not prove which directory the reader opened.
    if reader.workspace_root() != root
        || bound_identity != identity
        || evidence_workspace_identity(root)? != identity
    {
        return Err(invalid_startup(
            "DeepThink evidence workspace changed during configuration",
        ));
    }
    Ok(())
}

fn evidence_workspace_identity(root: &Path) -> io::Result<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;

        let metadata = root
            .metadata()
            .map_err(|_| invalid_startup("DeepThink evidence workspace is unavailable"))?;
        if !metadata.is_dir() {
            return Err(invalid_startup(
                "DeepThink evidence workspace must be a directory",
            ));
        }
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        Err(invalid_startup(
            "rooted DeepThink evidence reads are not available on this platform",
        ))
    }
}

fn ensure_deepthink_evidence_disjoint(
    workspace: &Path,
    kepik_home: &Path,
    home: &Path,
    scratch_root: &Path,
) -> io::Result<()> {
    let native = home.join(NATIVE_HOME_NAME);
    let legacy = home.join(LEGACY_HOME_NAME);
    // The daemon uses these two entries even if they resolve outside KEPIK_HOME.
    let sessions = kepik_home.join("sessions");
    let settings = kepik_home.join("settings.json");
    let unverified =
        || invalid_startup("DeepThink evidence workspace isolation could not be verified");
    for protected in [
        kepik_home,
        &sessions,
        &settings,
        &native,
        &legacy,
        scratch_root,
    ] {
        if !protected.is_absolute() {
            return Err(unverified());
        }
        // Resolve existing ancestors even for absent state directories. This
        // also refuses unresolved aliases instead of ignoring the protected root.
        let resolved =
            resolve_startup_path_named("DeepThink protected location", protected, |_| Ok(()))
                .map_err(|_| unverified())?;
        if contains_path(&resolved, workspace) || contains_path(workspace, &resolved) {
            return Err(invalid_startup(
                "DeepThink evidence workspace overlaps protected state or scratch",
            ));
        }
    }
    Ok(())
}

/// Parse `KEPIK_APPROVAL_TIMEOUT_S` as a whole number of seconds. The value is
/// bounded (`5s..=86400s`) and every malformed form fails closed: an empty,
/// non-integer, negative, zero, or out-of-range value refuses startup instead
/// of being silently reinterpreted as the default.
fn parse_approval_timeout(value: Option<OsString>) -> io::Result<Duration> {
    let Some(raw) = value else {
        return Ok(Duration::from_secs(DEFAULT_APPROVAL_TIMEOUT_S));
    };
    let raw = os_string_to_string("KEPIK_APPROVAL_TIMEOUT_S", raw)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_startup(
            "KEPIK_APPROVAL_TIMEOUT_S must be a whole number of seconds",
        ));
    }
    let seconds: u64 = trimmed.parse().map_err(|_| {
        invalid_startup(format!(
            "KEPIK_APPROVAL_TIMEOUT_S must be a whole number of seconds; got {raw:?}"
        ))
    })?;
    if !(MIN_APPROVAL_TIMEOUT_S..=MAX_APPROVAL_TIMEOUT_S).contains(&seconds) {
        return Err(invalid_startup(format!(
            "KEPIK_APPROVAL_TIMEOUT_S must be between {MIN_APPROVAL_TIMEOUT_S} and {MAX_APPROVAL_TIMEOUT_S} seconds; got {seconds}"
        )));
    }
    Ok(Duration::from_secs(seconds))
}

/// Resolve the B4(b1) `KEPIK_SUBAGENTS` gate ONCE at the product boundary.
///
/// DEFAULT OFF. Unset => OFF. The vocabulary matches `KEPIK_CONTEXT_SPINE`:
/// `1`/`true`/`on`/`yes` enable, `0`/`false`/`off`/`no` (and the empty string)
/// disable. ANY other value is a startup error naming the flag, and a present
/// non-Unicode value is an error rather than "unset" (`var_os` keeps them
/// distinct).
fn parse_subagents_flag(value: Option<OsString>) -> io::Result<bool> {
    let Some(value) = value else {
        return Ok(false);
    };
    let raw = os_string_to_string("KEPIK_SUBAGENTS", value)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "off" | "no" => Ok(false),
        "1" | "true" | "on" | "yes" => Ok(true),
        _ => Err(invalid_startup(format!(
            "KEPIK_SUBAGENTS must be one of 1, true, on, yes (enabled) or 0, false, off, no (disabled); got {raw:?}"
        ))),
    }
}

fn parse_bool_flag(name: &str, value: OsString) -> io::Result<bool> {
    let raw = os_string_to_string(name, value)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "false" | "off" => Ok(false),
        "1" | "true" | "on" => Ok(true),
        _ => Err(invalid_startup(format!(
            "{name} must be one of 0, 1, false, true, off, on"
        ))),
    }
}

/// Resolve the `KEPIK_MCP_STDIO` opt-in ONCE at the product boundary.
///
/// DEFAULT OFF (quarantine preserved). Unset => OFF. `1`/`true`/`on` enable,
/// `0`/`false`/`off` disable. Any other value is a startup error naming the
/// flag, and a present non-Unicode value is an error rather than "unset".
///
/// The user enables stdio servers by setting `KEPIK_MCP_STDIO=1` in the
/// daemon environment before launch. On Unix they run through the bubblewrap
/// planner; on Windows they run directly and are unsandboxed, and their
/// network cannot be isolated. See `McpStdioMount::spawn_with_env` and
/// `McpStdioMount::spawn_direct`.
fn parse_mcp_stdio_flag(value: Option<OsString>) -> io::Result<bool> {
    let Some(value) = value else {
        return Ok(false);
    };
    parse_bool_flag("KEPIK_MCP_STDIO", value)
}

fn invalid_startup(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn os_string_to_string(name: &str, value: OsString) -> io::Result<String> {
    value
        .into_string()
        .map_err(|_| invalid_startup(format!("{name} must contain valid UTF-8")))
}

fn absolute_path(name: &str, path: PathBuf) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(invalid_startup(format!(
            "{name} must be a non-empty absolute path"
        )));
    }
    Ok(path)
}

fn is_legacy_home_path(path: &Path, legacy_home: Option<&Path>) -> bool {
    legacy_home.is_some_and(|legacy| contains_path(legacy, path))
        || path.components().any(|component| {
            let Component::Normal(name) = component else {
                return false;
            };
            if cfg!(windows) {
                name.eq_ignore_ascii_case(LEGACY_HOME_NAME)
            } else {
                name == LEGACY_HOME_NAME
            }
        })
}

fn reject_legacy_home(path: &Path, legacy_home: Option<&Path>) -> io::Result<()> {
    if is_legacy_home_path(path, legacy_home) {
        return Err(invalid_startup(
            "KEPIK_HOME must not point to the legacy ~/.kern store or its descendants",
        ));
    }
    Ok(())
}

fn unsafe_startup_path(error: io::Error) -> io::Error {
    invalid_startup(format!("KEPIK_HOME cannot be resolved safely: {error}"))
}

fn resolve_startup_path(
    path: &Path,
    check: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    resolve_startup_path_named("KEPIK_HOME", path, check)
}

fn resolve_startup_path_named(
    label: &str,
    path: &Path,
    check: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    check(path)?;

    // Resolve existing ancestors, including symlinks, even when the final
    // state directory does not exist yet. Resolve each prefix before `..` so
    // symlink/parent combinations cannot hide a legacy-store destination.
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) => {
                // On Windows, a bare drive/UNC prefix (e.g. `C:`) cannot be
                // canonicalized before its `RootDir` (`\`) is pushed; doing so
                // fails with `ERROR_INVALID_FUNCTION` (os error 1).
                resolved.push(component.as_os_str());
                continue;
            }
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            _ => resolved.push(component.as_os_str()),
        }
        match std::fs::canonicalize(&resolved) {
            Ok(canonical) => resolved = canonical,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A dangling symlink is not a missing directory. Do not let
                // its unresolved target bypass the legacy-store check.
                match std::fs::symlink_metadata(&resolved) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(invalid_startup(format!(
                            "{label} contains an unresolved symbolic link"
                        )));
                    }
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        return Err(invalid_startup(format!(
                            "{label} cannot be resolved safely: {error}"
                        )));
                    }
                    _ => {}
                }
            }
            Err(error) => {
                return Err(invalid_startup(format!(
                    "{label} cannot be resolved safely: {error}"
                )))
            }
        }
        check(&resolved)?;
    }
    Ok(resolved)
}

fn contains_path(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        kepik_core::tools::fs::windows_containment::is_contained_in_windows_root(
            &root.to_string_lossy(),
            &path.to_string_lossy(),
        )
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

fn verify_project_root(files: &kepik_core::FsTool, kepik_home: &Path) -> io::Result<PathBuf> {
    files.verify_root_path()?;
    // KEPIK_HOME may not exist yet. Resolve existing ancestors before checking
    // overlap so startup refuses before creating state inside the grant.
    let home = resolve_startup_path(kepik_home, |_| Ok(()))?;
    let root = files.workspace_root();
    if contains_path(&home, root) || contains_path(root, &home) {
        return Err(invalid_startup(
            "project effects require the launch directory to be outside the daemon state directory",
        ));
    }
    Ok(home)
}

/// Compile-time Kepik repository root (`crates/kepik-daemon` -> `crates` ->
/// repository). A disposable effects workspace must never be placed inside the
/// repository that contains this binary's sources.
fn repository_root() -> io::Result<PathBuf> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| invalid_startup("cannot determine the Kepik source root"))?;
    // WSL cross-builds embed a rooted path without a Windows drive letter.
    // Qualify only the build path. Operator paths must already be absolute.
    std::path::absolute(source)
}

/// Resolve, create, and verify the staged effects workspace.
///
/// The rules mirror the user authorization: the workspace is absolute, outside
/// the Kepik repository, outside the user's home, disjoint from KEPIK_HOME, on a
/// local writable filesystem, and either absent (created here) or an existing
/// empty directory. Anything that cannot be verified is refused before the
/// daemon opens a socket.
fn resolve_effects_workspace(
    path: &Path,
    kepik_home: &Path,
    home: Option<&Path>,
) -> io::Result<PathBuf> {
    #[cfg(windows)]
    require_disk_path(path)?;
    let repository = repository_root()?;
    let home = home
        .filter(|candidate| candidate.is_absolute())
        .map(|candidate| {
            std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf())
        });
    let validate_final = |candidate: &Path| {
        if contains_path(&repository, candidate) {
            return Err(invalid_startup(
                    "KEPIK_EFFECTS_WORKSPACE must not be inside the Kepik repository; choose a dedicated disposable directory such as /var/tmp/kepik-demo",
                ));
        }
        if let Some(home) = home.as_deref() {
            if contains_path(home, candidate) {
                return Err(invalid_startup(
                    "KEPIK_EFFECTS_WORKSPACE must not be inside the user's home directory",
                ));
            }
        }
        if contains_path(kepik_home, candidate) || contains_path(candidate, kepik_home) {
            return Err(invalid_startup(
                "KEPIK_EFFECTS_WORKSPACE must not overlap the daemon state directory (KEPIK_HOME)",
            ));
        }
        // A workspace nested under a git checkout is still inside one:
        // walk the ancestor chain for a `.git` entry.
        let mut ancestor = Some(candidate);
        while let Some(directory) = ancestor {
            if directory.join(".git").exists() {
                return Err(invalid_startup(
                    "KEPIK_EFFECTS_WORKSPACE must not be inside a git repository; choose a dedicated disposable directory",
                ));
            }
            ancestor = directory.parent();
        }
        Ok(())
    };

    preflight_effects_workspace(
        path,
        validate_final,
        |path| resolve_startup_path_named("KEPIK_EFFECTS_WORKSPACE", path, |_| Ok(())),
        prepare_effects_workspace,
        probe_effects_workspace,
    )
}

fn preflight_effects_workspace(
    path: &Path,
    validate_final: impl Fn(&Path) -> io::Result<()>,
    resolve: impl FnOnce(&Path) -> io::Result<PathBuf>,
    prepare: impl FnOnce(&Path) -> io::Result<PathBuf>,
    probe: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    validate_final(path)?;
    // Check the full resolved destination, not the common ancestors visited
    // during resolution. The destination may not exist yet.
    let resolved = resolve(path)?;
    validate_final(&resolved)?;
    let canonical = prepare(&resolved)?;
    validate_final(&canonical)?;
    probe(&canonical)?;
    Ok(canonical)
}

fn prepare_effects_workspace(resolved: &Path) -> io::Result<PathBuf> {
    // Verify the filesystem type on the deepest existing ancestor before this
    // function creates anything, so a network mount is refused without writing.
    let existing = deepest_existing_ancestor(resolved);
    ensure_local_filesystem(&existing)?;

    match std::fs::metadata(resolved) {
        Ok(metadata) if !metadata.is_dir() => {
            return Err(invalid_startup(
                "KEPIK_EFFECTS_WORKSPACE must be a directory",
            ))
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir_all(resolved).map_err(|error| {
                invalid_startup(format!(
                    "KEPIK_EFFECTS_WORKSPACE could not be created: {error}"
                ))
            })?;
        }
        Err(error) => {
            return Err(invalid_startup(format!(
                "KEPIK_EFFECTS_WORKSPACE cannot be inspected: {error}"
            )))
        }
    }

    std::fs::canonicalize(resolved).map_err(|error| {
        invalid_startup(format!(
            "KEPIK_EFFECTS_WORKSPACE cannot be resolved safely: {error}"
        ))
    })
}

fn probe_effects_workspace(resolved: &Path) -> io::Result<()> {
    // The resolved destination can differ from its pre-creation ancestor.
    ensure_local_filesystem(resolved)?;
    let mut entries = std::fs::read_dir(resolved).map_err(|error| {
        invalid_startup(format!("KEPIK_EFFECTS_WORKSPACE cannot be read: {error}"))
    })?;
    if entries.next().is_some() {
        return Err(invalid_startup(
            "KEPIK_EFFECTS_WORKSPACE must be empty; choose a fresh disposable directory",
        ));
    }

    prove_writable(resolved)
}

/// Resolve and validate an explicit DeepThink `SessionScratch` root directory.
///
/// Fails closed if the path (or its canonical target through any symlink)
/// points inside:
/// - the compile-time Kepik repository or any git checkout (`.git` ancestor),
/// - the user's `$HOME` directory, or
/// - the legacy `~/.kern` tree (or any `.kern` path component).
///
/// The scratch root must be an absolute path on a local filesystem and, if it
/// already exists, must be a directory (never a regular file or dangling symlink).
pub(crate) fn resolve_scratch_root(
    path: &Path,
    home: Option<&Path>,
    legacy_home: Option<&Path>,
) -> io::Result<PathBuf> {
    let path = absolute_path("KEPIK_DEEPTHINK_SCRATCH_ROOT", path.to_path_buf())?;
    #[cfg(windows)]
    require_disk_path(&path)?;
    let repository = repository_root()?;
    let home = home
        .filter(|candidate| candidate.is_absolute())
        .map(|candidate| {
            std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf())
        });
    let validate_target = |candidate: &Path| {
        if is_legacy_home_path(candidate, legacy_home) {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_SCRATCH_ROOT must not point to ~/.kern or its descendants",
            ));
        }
        if contains_path(&repository, candidate) {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_SCRATCH_ROOT must not be inside the Kepik repository",
            ));
        }
        if let Some(home) = home.as_deref() {
            if contains_path(home, candidate) {
                return Err(invalid_startup(
                    "KEPIK_DEEPTHINK_SCRATCH_ROOT must not be inside the user's home directory",
                ));
            }
        }
        let mut ancestor = Some(candidate);
        while let Some(directory) = ancestor {
            if directory.join(".git").exists() {
                return Err(invalid_startup(
                    "KEPIK_DEEPTHINK_SCRATCH_ROOT must not be inside a git repository",
                ));
            }
            ancestor = directory.parent();
        }
        Ok(())
    };
    let check = |candidate: &Path| {
        if is_legacy_home_path(candidate, legacy_home) {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_SCRATCH_ROOT must not point to ~/.kern or its descendants",
            ));
        }
        if candidate == path {
            return validate_target(candidate);
        }
        Ok(())
    };

    let resolved = resolve_startup_path_named("KEPIK_DEEPTHINK_SCRATCH_ROOT", &path, check)?;
    validate_target(&resolved)?;

    match std::fs::symlink_metadata(&resolved) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_SCRATCH_ROOT must not be a symbolic link",
            ));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(invalid_startup(
                "KEPIK_DEEPTHINK_SCRATCH_ROOT must be a directory",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(invalid_startup(format!(
                "KEPIK_DEEPTHINK_SCRATCH_ROOT cannot be inspected: {error}"
            )));
        }
    }

    let existing = deepest_existing_ancestor(&resolved);
    let filesystem = filesystem_type(&existing).map_err(|error| {
        invalid_startup(format!(
            "cannot verify that KEPIK_DEEPTHINK_SCRATCH_ROOT is on a local filesystem: {error}"
        ))
    })?;
    if NETWORK_FILESYSTEM_TYPES.contains(&filesystem.as_str()) {
        return Err(invalid_startup(format!(
            "KEPIK_DEEPTHINK_SCRATCH_ROOT is on a network filesystem ({filesystem}); choose a local directory"
        )));
    }
    Ok(resolved)
}

fn deepest_existing_ancestor(path: &Path) -> PathBuf {
    let mut candidate = path;
    loop {
        if candidate.exists() {
            return candidate.to_path_buf();
        }
        match candidate.parent() {
            Some(parent) => candidate = parent,
            None => return path.to_path_buf(),
        }
    }
}

fn ensure_local_filesystem(path: &Path) -> io::Result<()> {
    let filesystem = filesystem_type(path).map_err(|error| {
        invalid_startup(format!(
            "cannot verify that KEPIK_EFFECTS_WORKSPACE is on a local filesystem: {error}"
        ))
    })?;
    if NETWORK_FILESYSTEM_TYPES.contains(&filesystem.as_str()) {
        return Err(invalid_startup(format!(
            "KEPIK_EFFECTS_WORKSPACE is on a network filesystem ({filesystem}); choose a local writable directory"
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn require_disk_path(path: &Path) -> io::Result<()> {
    use std::path::Prefix;
    if path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && !path.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Ok(());
    }
    Err(invalid_startup("a local Windows drive path is required"))
}

#[cfg(windows)]
fn windows_drive_kind(kind: u32) -> io::Result<String> {
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
    };
    match kind {
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK => Ok("local Windows volume".into()),
        DRIVE_REMOTE => Err(invalid_startup("network drives are not allowed")),
        _ => Err(invalid_startup(
            "no writable local volume could be verified",
        )),
    }
}

#[cfg(windows)]
fn filesystem_type(path: &Path) -> io::Result<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};

    require_disk_path(path)?;
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut volume = vec![0u16; 32_768];
    // SAFETY: name is a NUL-terminated UTF-16 string. The writable volume
    // buffer holds the stated number of UTF-16 units, including the terminator.
    if unsafe { GetVolumePathNameW(name.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // A folder may mount a different volume than the initial drive letter.
    // GetDriveTypeW requires the full mount point with a trailing backslash.
    let len = volume.iter().position(|&u| u == 0).unwrap_or(volume.len());
    if len == volume.len() || !volume[..len].ends_with(&[b'\\' as u16]) {
        return Err(invalid_startup("invalid Windows volume mount point"));
    }
    // SAFETY: volume contains a verified, terminated UTF-16 mount point.
    windows_drive_kind(unsafe { GetDriveTypeW(volume.as_ptr()) })
}

#[cfg(not(windows))]
/// Read `/proc/self/mountinfo` and return the filesystem type of the longest
/// mount point that contains `path`. Fails closed when the mount table cannot
/// be consulted: an unverifiable workspace is not accepted.
fn filesystem_type(path: &Path) -> io::Result<String> {
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo")?;
    let mut best: Option<(usize, String)> = None;
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        if fields.len() < 7 {
            continue;
        }
        let separator = match fields.iter().position(|field| *field == "-") {
            Some(position) => position,
            None => continue,
        };
        let Some(filesystem) = fields.get(separator + 1) else {
            continue;
        };
        let mount_point = unescape_mountinfo(fields[4]);
        let mount_path = Path::new(&mount_point);
        if !path.starts_with(mount_path) {
            continue;
        }
        let depth = mount_path.components().count();
        if best.as_ref().is_none_or(|(current, _)| depth >= *current) {
            best = Some((depth, (*filesystem).to_owned()));
        }
    }
    best.map(|(_, filesystem)| filesystem).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no mount entry contains the workspace path",
        )
    })
}

#[cfg(any(not(windows), test))]
fn unescape_mountinfo(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character == '\\' {
            let digits: String = chars.clone().take(3).collect();
            if digits.len() == 3 {
                if let Ok(code) = u8::from_str_radix(&digits, 8) {
                    output.push(code as char);
                    // Consume the three octal digits that were just decoded.
                    chars.nth(2);
                    continue;
                }
            }
        }
        output.push(character);
    }
    output
}

/// Prove the workspace is writable by creating, syncing, and removing a
/// uniquely named probe file. The workspace stays empty afterwards.
fn prove_writable(directory: &Path) -> io::Result<()> {
    for attempt in 0..8_u32 {
        let probe = directory.join(format!(
            ".kepik-effects-probe-{}-{attempt}",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(mut file) => {
                let written = file
                    .write_all(b"kepik effects workspace probe")
                    .and_then(|()| file.sync_all());
                drop(file);
                written.map_err(|error| {
                    invalid_startup(format!("KEPIK_EFFECTS_WORKSPACE is not writable: {error}"))
                })?;
                std::fs::remove_file(&probe).map_err(|error| {
                    invalid_startup(format!(
                        "KEPIK_EFFECTS_WORKSPACE probe could not be removed: {error}"
                    ))
                })?;
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(invalid_startup(format!(
                    "KEPIK_EFFECTS_WORKSPACE is not writable: {error}"
                )))
            }
        }
    }
    Err(invalid_startup(
        "KEPIK_EFFECTS_WORKSPACE is not writable: probe name collision",
    ))
}

pub(crate) fn is_real_model_id(model: &str) -> bool {
    !model.trim().is_empty() && model.trim() != "default" && !model.chars().any(char::is_control)
}

pub(crate) fn configured_default_model_from(configured: Option<&str>) -> String {
    configured
        .filter(|model| is_real_model_id(model))
        .unwrap_or(BUILTIN_DEFAULT_MODEL)
        .to_owned()
}

pub(crate) fn require_real_model(model: Option<&str>) -> io::Result<&str> {
    model.filter(|model| is_real_model_id(model)).ok_or_else(|| invalid(
        "session has no real model selected; choose a real model with /model before sending a prompt",
    ))
}

pub(crate) fn requested_model_or_default(requested: Option<&str>, fallback: String) -> String {
    requested
        .filter(|model| !model.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or(fallback)
}

pub(crate) fn known_models_from_sessions(
    sessions: Vec<SessionSummary>,
    fallback: String,
) -> Vec<String> {
    let mut models = sessions
        .into_iter()
        .map(|session| session.model)
        .filter(|model| is_real_model_id(model))
        .collect::<Vec<_>>();
    if is_real_model_id(&fallback) {
        models.push(fallback);
    }
    models.sort();
    models.dedup();
    models
}

/// Maximum number of journal events returned by one `history` response.
/// The Rust TUI and Python compatibility expect pagination in 200-event pages.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Dedicated paired Desktop dialogue, with no workspace capability.
    pub(crate) folderless: bool,
    pub bind: String,
    pub kepik_home: PathBuf,
    pub version: String,
    pub repo_version: String,
    pub provider_base_url: String,
    pub provider_api_key: String,
    /// Optional explicit first-party direct provider route resolved from
    /// `KEPIK_PROVIDER` and its dedicated credential / base URL override.
    /// When `None`, legacy proxy / compatible-chat routing and the default
    /// `gemini-4-neon` fallback remain untouched.
    pub(crate) first_party_route: Option<crate::provider_routes::FirstPartyRoute>,
    /// Resolved read-only tool posture. DEFAULT `true`: the daemon advertises
    /// and executes `read` only, and `capabilities` reports
    /// `tools_posture=read`. `KEPIK_TOOLS=off` (or its documented synonym
    /// `KEPIK_TOOLS=none`, or the legacy `KEPIK_READ_ONLY_SLICE=0`) turns it
    /// off; `KEPIK_EFFECTS=staged` and `KEPIK_EFFECTS=project` always resolve it
    /// to false because those postures own their own read/write/edit scope.
    pub read_only_slice: bool,
    /// B4(b1) subagent advertisement gate resolved once at startup from
    /// `KEPIK_SUBAGENTS`. DEFAULT `false`. It changes only the model-facing
    /// `spawn` advertisement; no child executor is wired in this build, so a
    /// spawn call is refused with a named durable receipt.
    pub subagents: bool,
    /// Advisory model review of older context. Desktop chooses this
    /// explicitly, while a raw daemon never adds provider calls by default.
    pub(crate) model_compaction: bool,
    /// Context/memory spine decision resolved once at startup. Default ON;
    /// `KEPIK_CONTEXT_SPINE=0` opts out. Tests may override it directly to pin
    /// the legacy request bytes without touching the process environment.
    pub(crate) context_spine: bool,
    /// Explicit effects posture; `Off` unless startup selected `staged` or
    /// `project`.
    pub(crate) effects: EffectsPosture,
    /// Verified disposable workspace root for the staged posture.
    pub(crate) effects_workspace: Option<PathBuf>,
    /// Opened by trusted startup configuration, never by a session request.
    project_files: Option<kepik_core::FsTool>,
    /// Explicitly opt in to DeepThink vNext orchestration; DEFAULT `false`.
    pub deepthink_enabled: bool,
    /// Configured DeepThink vNext compute depth tier (`D0`–`D3`); default `D0`.
    pub(crate) deepthink_effort: DeepThinkEffort,
    /// Optional explicit isolated scratchpad root (`SessionScratch` CAS);
    /// validated fail-closed to forbid repository, `$HOME`, and `~/.kern`.
    pub scratch_root: Option<PathBuf>,
    /// Explicitly opt in to the core read-only DeepThink controller; DEFAULT
    /// `false`, and refused unless DeepThink is enabled with an isolated
    /// scratch root.
    pub deepthink_controller: bool,
    /// The configured workspace and its already-open read capability.
    deepthink_evidence_workspace: Option<DeepThinkEvidenceWorkspace>,
    /// Operator-selected workspace-relative evidence files used only by the
    /// controller. Empty by default and never interpreted as "scan all".
    ///
    /// Crate-private on purpose: the list must only be set through the
    /// validating setter, so a direct assignment cannot smuggle an
    /// unvalidated path past the startup checks.
    pub(crate) deepthink_evidence_files: Vec<String>,
    /// Per-effect operator approval timeout. Pending approvals stay open this
    /// long (waiting for a client to attach and answer) before they are
    /// explicitly denied as timed out. Never a hardcoded constant: it is
    /// resolved from `KEPIK_APPROVAL_TIMEOUT_S` at startup and enforced by the
    /// scoped tool host's approval wait.
    pub approval_timeout: Duration,
    /// Execution network mode resolved once at startup. `Isolated` unless
    /// `KEPIK_EXEC_NET` explicitly selected another enforceable mode.
    pub(crate) sandbox_exec_net: kepik_core::NetworkMode,
    /// An additional local-volume grant for MXC, independent of cwd and network.
    pub(crate) sandbox_exec_root_machine: bool,
    /// Bubblewrap availability snapshot taken at startup. The capability
    /// report reads this snapshot instead of re-probing the environment.
    pub(crate) sandbox_status: kepik_core::SandboxStatus,
    /// Always `true`: MCP stdio mounts are quarantined in this build.
    pub(crate) mcp_disabled: bool,
    /// Completion review posture. Default OFF; `KEPIK_REVIEW=on` enables it and
    /// `KEPIK_REVIEW_MODEL` optionally selects the reviewer model.
    pub(crate) session_tools: bool,
    pub(crate) review_min_diff_lines: usize,
    pub(crate) review_enabled: bool,
    pub(crate) review_model: Option<String>,
    pub(crate) review_skip_if_verified: bool,
    pub(crate) review_fresh: bool,
}

/// Whether [`DaemonConfig::loopback`] may inherit provider credentials from
/// the process environment. Unit-test builds must never do so: a developer
/// shell with `KEPIK_BASE_URL`/`KEPIK_API_KEY` exported would otherwise leak
/// real credentials into every test daemon that constructs a config directly.
/// The daemon binary and integration tests are compiled without `cfg(test)`
/// and keep the production behavior.
#[cfg(test)]
pub(crate) const fn inherit_provider_environment() -> bool {
    false
}

#[cfg(not(test))]
const fn inherit_provider_environment() -> bool {
    true
}

pub(crate) fn env_home_os() -> Option<OsString> {
    #[cfg(windows)]
    {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
    }
}

impl DaemonConfig {
    /// Resolve and validate binary startup settings before any daemon effects.
    /// Programmatic fixtures can continue to use [`Self::loopback`].
    pub fn from_environment() -> io::Result<Self> {
        let folderless = match std::env::var_os("KEPIK_DESKTOP_CHAT") {
            None => false,
            Some(value) => parse_bool_flag("KEPIK_DESKTOP_CHAT", value)?,
        };
        if folderless
            && (std::env::var("KEPIK_DESKTOP_PIPE").as_deref() != Ok("1")
                || std::env::var("KEPIK_UI_CONTROL")
                    .ok()
                    .is_none_or(|s| s.is_empty())
                || std::env::var("KEPIK_EFFECTS").as_deref() != Ok("off")
                || std::env::var("KEPIK_TOOLS").as_deref() != Ok("off")
                || std::env::var_os("KEPIK_DEEPTHINK").is_some()
                || std::env::var_os("KEPIK_DEEPTHINK_CONTROLLER").is_some())
        {
            return Err(invalid_startup("Desktop chat requires a paired launcher with tools, effects and DeepThink disabled."));
        }
        let startup = StartupConfig::from_environment_with_deepthink(
            std::env::var_os("KEPIK_HOME"),
            env_home_os(),
            std::env::var_os("KEPIK_DAEMON_BIND"),
            std::env::var_os("KEPIK_READ_ONLY_SLICE"),
            std::env::var_os("KEPIK_EFFECTS"),
            std::env::var_os("KEPIK_EFFECTS_WORKSPACE"),
            std::env::var_os("KEPIK_DEEPTHINK"),
            std::env::var_os("KEPIK_DEEPTHINK_EFFORT"),
            std::env::var_os("KEPIK_DEEPTHINK_SCRATCH_ROOT"),
            std::env::var_os("KEPIK_DEEPTHINK_CONTROLLER"),
            std::env::var_os("KEPIK_DEEPTHINK_EVIDENCE_WORKSPACE"),
            std::env::var_os("KEPIK_DEEPTHINK_EVIDENCE_FILES"),
            std::env::var_os("KEPIK_APPROVAL_TIMEOUT_S"),
            std::env::var_os("KEPIK_EXEC_NET"),
            std::env::var_os("KEPIK_TOOLS"),
            std::env::var_os("KEPIK_MCP_STDIO"),
        )?;
        let first_party_route =
            crate::provider_routes::resolve_first_party_route_os(&|key| std::env::var_os(key))?;
        let mut config = match first_party_route {
            Some(route) => {
                // Direct first-party routes never consult legacy KEPIK_BASE_URL
                // or KEPIK_API_KEY so there is zero silent proxy fallback.
                let mut config = Self::loopback_with(startup.kepik_home, false, &|_| None);
                config.set_first_party_route(route);
                config
            }
            None => Self::loopback(startup.kepik_home),
        };
        config.bind = startup.bind;
        config.folderless = folderless;
        config.read_only_slice = startup.read_only_slice;
        // The ONE `KEPIK_SUBAGENTS` read. `var_os` keeps "present but not
        // Unicode" distinct from "unset"; the parser refuses the former.
        config.subagents = parse_subagents_flag(std::env::var_os("KEPIK_SUBAGENTS"))?;
        config.model_compaction = std::env::var_os("KEPIK_MODEL_COMPACTION")
            .map(|value| parse_bool_flag("KEPIK_MODEL_COMPACTION", value))
            .transpose()?
            .unwrap_or(false);
        // `from_env` is the ONE parser for the flag. `std::env::var(..).ok()`
        // would collapse "not valid UTF-8" into "unset", and unset means ON:
        // a malformed operator value must be a startup error, never a silent
        // fail-open into the posture the operator was trying to leave.
        config.context_spine = kepik_core::context_pipeline::ContextSpineConfig::from_env()
            .map_err(invalid_startup)?
            .enabled;
        config.effects = startup.effects;
        config.effects_workspace = startup.effects_workspace;
        if matches!(
            config.effects,
            EffectsPosture::Project | EffectsPosture::Machine
        ) {
            let cwd = std::env::current_dir().map_err(|error| {
                invalid_startup(format!("project launch directory is unavailable: {error}"))
            })?;
            if config.effects == EffectsPosture::Machine {
                config.enable_machine_effects(cwd)?;
            } else {
                config.enable_project_effects(cwd)?;
            }
        }
        if config.read_only_slice
            && !folderless
            && std::env::var("KEPIK_DESKTOP_PIPE").as_deref() == Ok("1")
        {
            config.enable_project_binding(std::env::current_dir()?, EffectsPosture::Off)?;
            config.subagents = false;
        }
        config.deepthink_enabled = startup.deepthink_enabled;
        config.deepthink_effort = startup.deepthink_effort;
        config.scratch_root = startup.scratch_root;
        config.deepthink_controller = startup.deepthink_controller;
        config.deepthink_evidence_workspace = startup.deepthink_evidence_workspace;
        config.deepthink_evidence_files = startup.deepthink_evidence_files;
        config.approval_timeout = startup.approval_timeout;
        config.sandbox_exec_net = startup.sandbox_exec_net;
        config.sandbox_exec_root_machine = kepik_core::tools::WorkspaceAccess::resolve(
            config.effects == EffectsPosture::Machine,
            std::env::var_os("KEPIK_EXEC_ROOT").as_deref(),
        )
        .map_err(invalid_startup)?
            == kepik_core::tools::WorkspaceAccess::MachineCommands;
        config.sandbox_status = startup.sandbox_status;
        config.mcp_disabled = startup.mcp_disabled;
        config.session_tools = match std::env::var_os("KEPIK_SESSION_TOOLS") {
            Some(value) => parse_bool_flag("KEPIK_SESSION_TOOLS", value)?,
            None => true,
        };
        config.review_min_diff_lines = match std::env::var_os("KEPIK_REVIEW_MIN_DIFF_LINES") {
            Some(value) => os_string_to_string("KEPIK_REVIEW_MIN_DIFF_LINES", value)?
                .parse::<usize>()
                .map_err(|_| {
                    invalid_startup("KEPIK_REVIEW_MIN_DIFF_LINES must be a nonnegative integer")
                })?,
            None => 0,
        };
        config.review_enabled = match std::env::var_os("KEPIK_REVIEW") {
            Some(value) => parse_bool_flag("KEPIK_REVIEW", value)?,
            None => false,
        };
        config.review_model = match std::env::var_os("KEPIK_REVIEW_MODEL") {
            Some(value) => {
                let model = os_string_to_string("KEPIK_REVIEW_MODEL", value)?;
                if !is_real_model_id(&model) {
                    return Err(invalid_startup(
                        "KEPIK_REVIEW_MODEL must name a real model id",
                    ));
                }
                Some(model)
            }
            None => None,
        };
        config.review_skip_if_verified = match std::env::var_os("KEPIK_REVIEW_SKIP_IF_VERIFIED") {
            Some(value) => parse_bool_flag("KEPIK_REVIEW_SKIP_IF_VERIFIED", value)?,
            None => true,
        };
        config.review_fresh = match std::env::var_os("KEPIK_FRESH_REVIEW") {
            Some(value) => parse_bool_flag("KEPIK_FRESH_REVIEW", value)?,
            None => true,
        };
        Ok(config)
    }

    /// Resolve the completion-review posture for the engine boundary. The
    /// reviewer defaults to the session model when no explicit review model
    /// is configured, so a billed call never sends an empty model id.
    pub(crate) fn review_config(
        &self,
        session_model: &str,
    ) -> kepik_core::engine::review::ReviewConfig {
        kepik_core::engine::review::ReviewConfig {
            enabled: self.review_enabled,
            min_diff_lines: self.review_min_diff_lines,
            review_model: self
                .review_model
                .clone()
                .or_else(|| Some(session_model.to_owned())),
            skip_if_verified: self.review_skip_if_verified,
            fresh_review: self.review_fresh,
            ..Default::default()
        }
    }

    pub fn loopback(kepik_home: impl Into<PathBuf>) -> Self {
        Self::loopback_with(kepik_home, inherit_provider_environment(), &|key| {
            std::env::var(key).ok()
        })
    }

    /// Construct a loopback config with an explicit provider-environment
    /// policy and reader. `inherit_environment` decides whether the reader is
    /// consulted at all; unit tests use it with `false` and an environment
    /// that would leak credentials, proving the test policy is authoritative.
    pub(crate) fn loopback_with(
        kepik_home: impl Into<PathBuf>,
        inherit_environment: bool,
        environment: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        // Merge resolution: the version fields keep the main worktree's
        // `kepik_core::MANIFEST_VERSION` (single canonical version source,
        // commit cc08294); the daemon lane's loopback_with structure remains.
        let mut config = Self {
            bind: "127.0.0.1:0".into(),
            kepik_home: kepik_home.into(),
            version: kepik_core::MANIFEST_VERSION.into(),
            repo_version: kepik_core::MANIFEST_VERSION.into(),
            provider_base_url: String::new(),
            provider_api_key: String::new(),
            first_party_route: None,
            folderless: false,
            read_only_slice: false,
            // Programmatic fixtures default the B4(b1) gate OFF; only the
            // production constructor resolves it from `KEPIK_SUBAGENTS`.
            subagents: false,
            model_compaction: false,
            // Programmatic fixtures keep the legacy request bytes by default;
            // the production constructor resolves the flag from the
            // environment (default ON). Tests that exercise the spine set it
            // explicitly, so no test depends on the developer's shell.
            context_spine: false,
            effects: EffectsPosture::Off,
            effects_workspace: None,
            project_files: None,
            deepthink_enabled: false,
            deepthink_effort: DeepThinkEffort::D0,
            scratch_root: None,
            deepthink_controller: false,
            deepthink_evidence_workspace: None,
            deepthink_evidence_files: Vec::new(),
            approval_timeout: Duration::from_secs(DEFAULT_APPROVAL_TIMEOUT_S),
            // Loopback fixtures get the safe posture: isolated networking, the
            // same bubblewrap snapshot a real startup would take, and MCP
            // stdio disabled. A fixture therefore cannot accidentally
            // advertise an open network mode or an enabled MCP mount.
            sandbox_exec_net: kepik_core::NetworkMode::Isolated,
            sandbox_exec_root_machine: false,
            sandbox_status: snapshot_sandbox_status(kepik_core::NetworkMode::Isolated),
            mcp_disabled: true,
            session_tools: false,
            review_min_diff_lines: 0,
            review_enabled: false,
            review_model: None,
            review_skip_if_verified: true,
            review_fresh: true,
        };
        if inherit_environment {
            config.provider_base_url = environment("KEPIK_BASE_URL").unwrap_or_default();
            config.provider_api_key = environment("KEPIK_API_KEY").unwrap_or_default();
        }
        config
    }

    /// Effective sandbox network mode resolved at startup.
    pub fn sandbox_exec_net(&self) -> kepik_core::NetworkMode {
        self.sandbox_exec_net
    }

    /// Override the resolved exec network ceiling (programmatic fixtures
    /// and tests; production startup resolves it once from
    /// `KEPIK_EXEC_NET` and never re-reads the environment).
    pub fn set_sandbox_exec_net(&mut self, mode: kepik_core::NetworkMode) {
        self.sandbox_exec_net = mode;
        self.sandbox_status = snapshot_sandbox_status(mode);
    }

    /// Bubblewrap availability snapshot resolved at startup.
    pub fn sandbox_status(&self) -> &kepik_core::SandboxStatus {
        &self.sandbox_status
    }

    /// Whether MCP stdio mounts are disabled. Default `true`; the operator
    /// opts in with `KEPIK_MCP_STDIO=1` in the daemon environment.
    pub fn mcp_disabled(&self) -> bool {
        self.mcp_disabled
    }

    /// The private desktop transport may own a verified project or an
    /// explicitly paired dialogue. A project-bound effects-off daemon
    /// (the Desktop read-only level) is the project case; a raw
    /// effects-off daemon without a project is neither.
    pub fn validate_desktop_launch(&self) -> io::Result<()> {
        self.validate_chat_scope()?;
        if self.bind != "127.0.0.1:0"
            || (!self.folderless
                && (self.project_files.is_none()
                    || !(matches!(
                        self.effects,
                        EffectsPosture::Project | EffectsPosture::Machine
                    ) || self.paired_read_only())))
        {
            return Err(invalid_startup(
                "Desktop requires a private port and a project or a paired chat.",
            ));
        }
        Ok(())
    }

    pub(crate) fn paired_read_only(&self) -> bool {
        self.effects == EffectsPosture::Off && self.read_only_slice && self.project_files.is_some()
    }

    pub(crate) fn workspace_access(&self) -> kepik_core::tools::WorkspaceAccess {
        use kepik_core::tools::WorkspaceAccess;
        match (self.effects, self.sandbox_exec_root_machine) {
            (EffectsPosture::Machine, true) => WorkspaceAccess::MachineCommands,
            (EffectsPosture::Machine, false) => WorkspaceAccess::MachineFiles,
            _ => WorkspaceAccess::Project,
        }
    }

    pub(crate) fn validate_chat_scope(&self) -> io::Result<()> {
        if self.sandbox_exec_root_machine
            && (self.effects != EffectsPosture::Machine || !cfg!(windows))
        {
            return Err(invalid_startup(
                "Machine commands require the machine posture on Windows",
            ));
        }
        if self.folderless
            && (self.effects != EffectsPosture::Off
                || self.project_files.is_some()
                || self.effects_workspace.is_some()
                || self.read_only_slice
                || self.subagents
                || self.context_spine
                || self.deepthink_enabled
                || self.deepthink_controller
                || self.sandbox_exec_net != kepik_core::NetworkMode::Isolated)
        {
            return Err(invalid_startup(
                "Desktop chat cannot use a project, tools or project context.",
            ));
        }
        Ok(())
    }

    /// Explicit first-party direct provider route, if configured.
    pub fn first_party_route(&self) -> Option<&crate::provider_routes::FirstPartyRoute> {
        self.first_party_route.as_ref()
    }

    /// Pin this config to a validated direct first-party provider route.
    pub fn set_first_party_route(&mut self, route: crate::provider_routes::FirstPartyRoute) {
        self.provider_base_url = route.base_url().to_owned();
        self.provider_api_key = route.api_key().to_owned();
        self.first_party_route = Some(route);
    }

    /// Select the staged effects posture for a programmatically constructed
    /// config (tests and fixtures).
    ///
    /// Production selection goes through `KEPIK_EFFECTS=staged`, which performs
    /// the full startup validation (repository, home, KEPIK_HOME, emptiness,
    /// writable local filesystem). This helper only enforces that the root is
    /// absolute; trusted in-process callers own the rest. `on` is not
    /// reachable from here.
    pub fn enable_staged_effects(&mut self, workspace: impl Into<PathBuf>) -> io::Result<()> {
        let workspace = workspace.into();
        if !workspace.is_absolute() {
            return Err(invalid_startup(
                "staged effects workspace must be an absolute path",
            ));
        }
        self.effects = EffectsPosture::Staged;
        self.effects_workspace = Some(workspace);
        self.project_files = None;
        Ok(())
    }

    /// Bind the project grant to an operator-selected directory. The binary
    /// passes its launch directory; in-process callers provide it explicitly.
    pub fn enable_project_effects(&mut self, workspace: impl AsRef<Path>) -> io::Result<()> {
        self.enable_project_binding(workspace, EffectsPosture::Project)
    }

    /// Keep the project handle and permit explicit local absolute paths.
    pub fn enable_machine_effects(&mut self, workspace: impl AsRef<Path>) -> io::Result<()> {
        self.enable_project_binding(workspace, EffectsPosture::Machine)
    }

    fn enable_project_binding(
        &mut self,
        workspace: impl AsRef<Path>,
        posture: EffectsPosture,
    ) -> io::Result<()> {
        let files = kepik_core::FsTool::new(workspace).map_err(|error| {
            invalid_startup(format!(
                "project launch directory cannot be opened: {error}"
            ))
        })?;
        if files.workspace_root().to_str().is_none() {
            return Err(invalid_startup("project launch directory must be UTF-8"));
        }
        let state = verify_project_root(&files, &self.kepik_home)?;
        if posture == EffectsPosture::Machine {
            kepik_core::tools::WorkspaceAccess::validate_machine_project(
                files.workspace_root(),
                &state,
            )?;
        }
        self.effects = posture;
        self.effects_workspace = None;
        self.read_only_slice = posture == EffectsPosture::Off;
        self.project_files = Some(files);
        Ok(())
    }

    /// A paired operator may share one separate local directory for observation.
    /// Never add it to the process sandbox or the project's writable roots.
    pub(crate) fn reference_files(
        &self,
        workspace: &Path,
        path: &Path,
    ) -> io::Result<kepik_core::FsTool> {
        let denied = || {
            invalid_startup("Select a separate local folder outside Kepik state and the project.")
        };
        let project = self.project_files_for(workspace)?.ok_or_else(denied)?;
        if !path.is_absolute() || path.parent().is_none() {
            return Err(denied());
        }
        let root = resolve_startup_path_named("Reference folder", path, |p| {
            #[cfg(windows)]
            if !matches!(p.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
            {
                return Err(denied());
            }
            if p.components().any(|c| {
                c.as_os_str().eq_ignore_ascii_case(NATIVE_HOME_NAME)
                    || c.as_os_str().eq_ignore_ascii_case(LEGACY_HOME_NAME)
            }) {
                return Err(denied());
            }
            Ok(())
        })?;
        if root.parent().is_none()
            || contains_path(&root, project.workspace_root())
            || contains_path(project.workspace_root(), &root)
            || env_home_os()
                .and_then(|p| PathBuf::from(p).canonicalize().ok())
                .is_some_and(|home| contains_path(&root, &home))
        {
            return Err(denied());
        }
        let files = kepik_core::FsTool::new(&root).map_err(|_| denied())?;
        if files.workspace_root() != root {
            return Err(denied());
        }
        verify_project_root(&files, &self.kepik_home)?;
        Ok(files)
    }

    /// Session metadata can select a session, not a filesystem capability.
    /// Check it on both creation and execution, then return the startup handle.
    pub(crate) fn project_files_for(
        &self,
        workspace: &Path,
    ) -> io::Result<Option<&kepik_core::FsTool>> {
        if !matches!(
            self.effects,
            EffectsPosture::Project | EffectsPosture::Machine
        ) && !self.paired_read_only()
        {
            return Ok(None);
        }
        let files = self.project_files.as_ref().ok_or_else(|| {
            invalid_startup("project effects require a verified launch directory")
        })?;
        if workspace.canonicalize()? != files.workspace_root() {
            return Err(invalid_startup(
                "project effects require the session workspace to match the launch directory",
            ));
        }
        verify_project_root(files, &self.kepik_home)?;
        Ok(Some(files))
    }

    /// Resolve a verified workspace `FsTool` for the effective turn posture.
    /// When a `Staged` (`ask`) daemon is promoted live to `Auto` (`Project`) or
    /// `FullAccess` (`Machine`), `self.project_files` was not opened at startup,
    /// so construct and verify the workspace handle on demand.
    pub(crate) fn project_files_for_posture(
        &self,
        workspace: &Path,
        posture: EffectsPosture,
    ) -> io::Result<Option<kepik_core::FsTool>> {
        if self.folderless
            || self.effects == EffectsPosture::Off
            || self.read_only_slice
            || !matches!(posture, EffectsPosture::Project | EffectsPosture::Machine)
        {
            return Ok(None);
        }
        if let Some(files) = self.project_files.as_ref() {
            if workspace.canonicalize()? != files.workspace_root() {
                return Err(invalid_startup(
                    "project effects require the session workspace to match the launch directory",
                ));
            }
            let state = verify_project_root(files, &self.kepik_home)?;
            if posture == EffectsPosture::Machine {
                kepik_core::tools::WorkspaceAccess::validate_machine_project(
                    files.workspace_root(),
                    &state,
                )?;
            }
            return Ok(Some(files.clone()));
        }
        if self.effects != EffectsPosture::Staged {
            return Err(invalid_startup(
                "project effects require a verified launch directory",
            ));
        }
        let files = kepik_core::FsTool::new(workspace).map_err(|error| {
            invalid_startup(format!(
                "project launch directory cannot be opened: {error}"
            ))
        })?;
        if files.workspace_root().to_str().is_none() {
            return Err(invalid_startup("project launch directory must be UTF-8"));
        }
        let state = verify_project_root(&files, &self.kepik_home)?;
        if posture == EffectsPosture::Machine {
            kepik_core::tools::WorkspaceAccess::validate_machine_project(
                files.workspace_root(),
                &state,
            )?;
        }
        Ok(Some(files))
    }

    /// Observable effects posture name (`off`, `staged`, `project`, `machine`, or `on`).
    pub fn effects_posture(&self) -> &'static str {
        self.effects.as_str()
    }

    /// Verified disposable workspace root when the staged posture is selected.
    pub fn effects_workspace(&self) -> Option<&Path> {
        self.effects_workspace.as_deref()
    }

    /// Workspace root for discovering `.kepik/skills/<slug>/SKILL.md`, when
    /// this daemon is bound to a project or staged workspace.
    pub(crate) fn skills_workspace_root(&self) -> Option<&Path> {
        self.project_files
            .as_ref()
            .map(kepik_core::FsTool::workspace_root)
            .or(self.effects_workspace.as_deref())
    }

    /// Only a staged workspace is public. Project cwd uses the paired handshake.
    pub fn effects_workspace_report(&self) -> Option<String> {
        self.effects_workspace
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
    }

    /// Explicitly configure DeepThink vNext on a programmatically constructed
    /// config with fail-closed validation of `effort` (`D0`–`D3`) and optional
    /// `scratch_root` (must be outside repo, `$HOME`, and `~/.kern`).
    pub fn configure_deepthink(
        &mut self,
        enabled: bool,
        effort: &str,
        scratch_root: Option<PathBuf>,
    ) -> io::Result<()> {
        let parsed_effort = DeepThinkEffort::parse(effort)?;
        let home = env_home_os().map(PathBuf::from);
        let legacy_home = home
            .as_deref()
            .filter(|path| path.is_absolute())
            .and_then(|path| std::fs::canonicalize(path.join(LEGACY_HOME_NAME)).ok());
        let resolved_scratch = match scratch_root {
            Some(path) => Some(resolve_scratch_root(
                &path,
                home.as_deref(),
                legacy_home.as_deref(),
            )?),
            None => None,
        };
        self.deepthink_enabled = enabled;
        self.deepthink_effort = parsed_effort;
        self.scratch_root = resolved_scratch;
        // The controller opt-in never outlives its prerequisites: without
        // DeepThink, or without an isolated scratch root, it is cleared.
        if !enabled || self.scratch_root.is_none() {
            self.deepthink_controller = false;
            self.deepthink_evidence_workspace = None;
            self.deepthink_evidence_files.clear();
        }
        Ok(())
    }

    /// Bind the production evidence reader for trusted in-process setup.
    /// `home` locates the default native and legacy state stores; fixtures may
    /// supply a disposable stand-in. Rebinding requires a new file selection.
    pub fn configure_deepthink_evidence_workspace(
        &mut self,
        workspace: &Path,
        home: &Path,
    ) -> io::Result<()> {
        if !self.deepthink_controller {
            return Err(invalid_startup(
                "DeepThink evidence workspace requires the controller opt-in",
            ));
        }
        let scratch_root = self.scratch_root().ok_or_else(|| {
            invalid_startup("the DeepThink controller requires an isolated scratch root")
        })?;
        let binding = DeepThinkEvidenceWorkspace::bind(
            workspace,
            &self.kepik_home,
            Some(home),
            scratch_root,
        )?;
        self.deepthink_evidence_workspace = Some(binding);
        self.deepthink_evidence_files.clear();
        Ok(())
    }

    /// Choose the exact workspace-relative files the controller may read for
    /// evidence. This is an operator/startup API, not a model tool. The list
    /// is validated and replaced atomically; an empty list is allowed while
    /// configuring but a controller turn refuses it before provider calls.
    pub fn configure_deepthink_evidence_files(&mut self, files: Vec<String>) -> io::Result<()> {
        if files.is_empty() {
            self.deepthink_evidence_files.clear();
            return Ok(());
        }
        if !self.deepthink_controller {
            return Err(invalid_startup(
                "DeepThink evidence selection requires the controller opt-in",
            ));
        }
        if self.deepthink_evidence_workspace.is_none() {
            return Err(invalid_startup(
                "DeepThink evidence selection requires a configured evidence workspace",
            ));
        }
        if files.len() > DEEPTHINK_EVIDENCE_FILES_MAX {
            return Err(invalid_startup(format!(
                "DeepThink evidence selection accepts at most {DEEPTHINK_EVIDENCE_FILES_MAX} files"
            )));
        }
        let mut selected = Vec::with_capacity(files.len());
        for file in files {
            validate_deepthink_evidence_name(&file)?;
            if !selected.iter().any(|existing| existing == &file) {
                selected.push(file);
            }
        }
        self.deepthink_evidence_files = selected;
        Ok(())
    }

    /// Exact operator-selected evidence files. An empty result is not a
    /// request to scan: controller startup/turn admission fails closed.
    pub fn deepthink_evidence_files(&self) -> &[String] {
        &self.deepthink_evidence_files
    }

    pub(crate) fn admit_deepthink_evidence(
        &self,
        session_workspace: &Path,
        scratch_root: &Path,
    ) -> io::Result<Arc<kepik_core::FsTool>> {
        if self.deepthink_evidence_files.is_empty() {
            return Err(invalid_startup(
                "the DeepThink controller requires an explicit, non-empty list of workspace-relative evidence files",
            ));
        }
        self.deepthink_evidence_workspace
            .as_ref()
            .ok_or_else(|| invalid_startup("DeepThink requires a configured evidence workspace"))?
            .for_session(session_workspace, &self.kepik_home, scratch_root)
    }

    /// Explicitly opt in to the core read-only DeepThink controller.
    ///
    /// The controller replaces the daemon's live telemetry shim with the core
    /// five-phase controller: research/imagine over bounded workspace evidence,
    /// then a fresh cold-room audit per candidate claim. It is DEFAULT OFF, and
    /// it requires DeepThink to be enabled with an isolated scratch root —
    /// without that isolation the run would lose its per-turn evidence
    /// separation.
    pub fn configure_deepthink_controller(&mut self, enabled: bool) -> io::Result<()> {
        if enabled && !self.deepthink_enabled {
            return Err(invalid_startup(
                "the DeepThink controller requires DeepThink to be enabled",
            ));
        }
        if enabled && self.scratch_root.is_none() {
            return Err(invalid_startup(
                "the DeepThink controller requires an isolated scratch root",
            ));
        }
        self.deepthink_controller = enabled;
        if !enabled {
            self.deepthink_evidence_workspace = None;
            self.deepthink_evidence_files.clear();
        }
        Ok(())
    }

    /// Observable DeepThink controller opt-in flag (default `false`).
    pub fn deepthink_controller_enabled(&self) -> bool {
        self.deepthink_controller
    }

    /// Observable DeepThink vNext enablement flag (default `false`).
    pub fn deepthink_enabled(&self) -> bool {
        self.deepthink_enabled
    }

    /// Observable DeepThink vNext effort / depth tier name (`D0`–`D3`).
    pub fn deepthink_effort(&self) -> &'static str {
        self.deepthink_effort.as_str()
    }

    /// Validated explicit scratch root if configured.
    pub fn scratch_root(&self) -> Option<&Path> {
        self.scratch_root.as_deref()
    }

    /// Effective per-effect approval timeout. A pending approval waits this
    /// long for a client to attach and answer, then is explicitly denied as
    /// timed out. Explicit configuration, never a hardcoded constant.
    pub fn approval_timeout(&self) -> Duration {
        self.approval_timeout
    }

    /// Effective approval timeout in whole seconds, for truthful wire reports.
    pub fn approval_timeout_secs(&self) -> u64 {
        self.approval_timeout.as_secs()
    }

    /// Override the approval timeout on a programmatically constructed config
    /// (tests and fixtures). Validates the same bounds as startup and fails
    /// closed, so a fixture cannot install an unbounded or zero deadline.
    pub fn set_approval_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        let seconds = timeout.as_secs();
        let nanos_ok = timeout.subsec_nanos() == 0;
        if !nanos_ok || !(MIN_APPROVAL_TIMEOUT_S..=MAX_APPROVAL_TIMEOUT_S).contains(&seconds) {
            return Err(invalid_startup(format!(
                "approval timeout must be a whole number of seconds between {MIN_APPROVAL_TIMEOUT_S} and {MAX_APPROVAL_TIMEOUT_S}; got {timeout:?}"
            )));
        }
        self.approval_timeout = timeout;
        Ok(())
    }
}

#[cfg(test)]
mod effects_config_tests {
    use super::*;
    use tempfile::tempdir;

    const REQUESTED_IDENTITY: &str = "/fixture/requested";
    const DISPOSABLE_IDENTITY: &str = "/fixture/disposable";
    const PROTECTED_IDENTITY: &str = "/fixture/protected";

    #[derive(Default)]
    struct PreflightTouches {
        create: Vec<PathBuf>,
        probe: Vec<PathBuf>,
    }

    // Exercise the startup ordering with invented identities. The callbacks
    // only record which paths reached the two write boundaries.
    fn effects_preflight_fixture(
        resolved: io::Result<&str>,
        prepared: Option<&str>,
    ) -> (io::Result<PathBuf>, PreflightTouches) {
        let mut touches = PreflightTouches::default();
        let outcome = preflight_effects_workspace(
            Path::new(REQUESTED_IDENTITY),
            |candidate| {
                if candidate == Path::new(REQUESTED_IDENTITY)
                    || candidate == Path::new(DISPOSABLE_IDENTITY)
                {
                    Ok(())
                } else if candidate == Path::new(PROTECTED_IDENTITY) {
                    Err(invalid_startup("protected fixture identity"))
                } else {
                    Err(invalid_startup("unverified fixture identity"))
                }
            },
            |_| resolved.map(PathBuf::from),
            |candidate| {
                touches.create.push(candidate.to_path_buf());
                Ok(prepared.map_or(candidate, Path::new).to_path_buf())
            },
            |candidate| {
                touches.probe.push(candidate.to_path_buf());
                Ok(())
            },
        );
        (outcome, touches)
    }

    #[test]
    fn effects_workspace_preflight_admits_a_verified_resolved_identity() {
        let disposable = PathBuf::from(DISPOSABLE_IDENTITY);
        let (outcome, touches) = effects_preflight_fixture(Ok(DISPOSABLE_IDENTITY), None);
        assert_eq!(outcome.unwrap(), disposable);
        let expected = std::slice::from_ref(&disposable);
        assert_eq!(touches.create.as_slice(), expected);
        assert_eq!(touches.probe.as_slice(), expected);
    }

    #[test]
    fn effects_workspace_preflight_refuses_protected_and_unverified_identities_before_writes() {
        for (resolution, expected_error) in [
            (Ok(PROTECTED_IDENTITY), "protected fixture identity"),
            (Ok("/fixture/unverified"), "unverified fixture identity"),
            (
                Err(invalid_startup("no resolved identity")),
                "no resolved identity",
            ),
        ] {
            let (outcome, touches) = effects_preflight_fixture(resolution, None);
            assert_eq!(
                (touches.create.len(), touches.probe.len()),
                (0, 0),
                "{expected_error}"
            );
            assert_eq!(outcome.unwrap_err().to_string(), expected_error);
        }
    }

    #[test]
    fn effects_workspace_preflight_rechecks_the_final_identity_before_probing() {
        let (outcome, touches) =
            effects_preflight_fixture(Ok(DISPOSABLE_IDENTITY), Some(PROTECTED_IDENTITY));
        assert_eq!(touches.create, [PathBuf::from(DISPOSABLE_IDENTITY)]);
        assert!(touches.probe.is_empty());
        assert_eq!(
            outcome.unwrap_err().to_string(),
            "protected fixture identity"
        );
    }

    fn startup(
        kepik_home: &Path,
        home: Option<&Path>,
        read_only_slice: Option<&str>,
        effects: Option<&str>,
        workspace: Option<&Path>,
    ) -> io::Result<StartupConfig> {
        StartupConfig::from_environment(
            Some(kepik_home.as_os_str().to_owned()),
            home.map(|path| path.as_os_str().to_owned()),
            Some(OsString::from("127.0.0.1:0")),
            read_only_slice.map(OsString::from),
            effects.map(OsString::from),
            workspace.map(|path| path.as_os_str().to_owned()),
            None,
        )
    }

    #[test]
    fn effects_posture_defaults_to_off() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let startup = startup(kepik_home.path(), Some(home.path()), None, None, None).unwrap();
        assert_eq!(startup.effects, EffectsPosture::Off);
        assert_eq!(startup.effects_workspace, None);
    }

    #[test]
    fn unknown_effects_value_is_a_startup_error() {
        let kepik_home = tempdir().unwrap();
        let error = startup(kepik_home.path(), None, None, Some("stagedd"), None).unwrap_err();
        assert!(
            error.to_string().contains("KEPIK_EFFECTS must be one of"),
            "{error}"
        );
    }

    #[test]
    fn on_effects_posture_is_refused() {
        let kepik_home = tempdir().unwrap();
        let error = startup(kepik_home.path(), None, None, Some("on"), None).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("KEPIK_EFFECTS=on is refused"), "{message}");
        assert!(message.contains("staged"), "{message}");
    }

    #[test]
    fn project_posture_needs_no_workspace_and_refuses_one() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let resolved = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("project"),
            None,
        )
        .unwrap();
        assert_eq!(resolved.effects, EffectsPosture::Project);
        assert_eq!(resolved.effects_workspace, None);
        assert!(!resolved.read_only_slice);
        let workspace = tempdir().unwrap();
        let error = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("project"),
            Some(workspace.path()),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("is not used by KEPIK_EFFECTS=project"),
            "{error}"
        );
    }

    #[test]
    fn paired_bindings_reject_mismatched_and_private_directories() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("not-created");
        let project = temp.path().join("project");
        let other = temp.path().join("other");
        let private = temp.path().join(".kepik");
        for path in [&project, &other, &private] {
            std::fs::create_dir(path).unwrap();
        }
        for level in [
            EffectsPosture::Off,
            EffectsPosture::Project,
            EffectsPosture::Machine,
        ] {
            let mut cfg = DaemonConfig::loopback(&state);
            assert!(cfg.enable_project_binding(temp.path(), level).is_err());
            if level == EffectsPosture::Machine {
                assert!(cfg.enable_machine_effects(&private).is_err());
            }
            cfg.enable_project_binding(&project, level).unwrap();
            assert!(cfg.project_files_for(&other).is_err());
            assert_eq!(
                cfg.project_files_for(&project)
                    .unwrap()
                    .unwrap()
                    .workspace_root(),
                project.canonicalize().unwrap()
            );
        }
        assert!(!state.exists());
    }

    #[test]
    fn machine_posture_needs_no_workspace_and_refuses_one() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let resolved = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("machine"),
            None,
        )
        .unwrap();
        assert_eq!(resolved.effects, EffectsPosture::Machine);
        assert_eq!(resolved.effects_workspace, None);
        assert!(resolved.effects.is_mutating());
        let workspace = tempdir().unwrap();
        let error = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("machine"),
            Some(workspace.path()),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("is not used by KEPIK_EFFECTS=machine"),
            "{error}"
        );
    }

    #[test]
    fn project_posture_refuses_contradictory_read_and_tool_flags() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let read_only = startup(
            kepik_home.path(),
            Some(home.path()),
            Some("1"),
            Some("project"),
            None,
        )
        .unwrap_err();
        assert!(
            read_only
                .to_string()
                .contains("KEPIK_READ_ONLY_SLICE=1 cannot be combined with KEPIK_EFFECTS=project"),
            "{read_only}"
        );
        let tools_off = StartupConfig::from_environment_with_deepthink(
            Some(kepik_home.path().as_os_str().to_owned()),
            Some(home.path().as_os_str().to_owned()),
            Some(OsString::from("127.0.0.1:0")),
            Some(OsString::from("0")),
            Some(OsString::from("project")),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(OsString::from("off")),
            None,
        )
        .unwrap_err();
        assert!(
            tools_off
                .to_string()
                .contains("KEPIK_TOOLS=off cannot be combined with KEPIK_EFFECTS=project"),
            "{tools_off}"
        );
    }

    #[test]
    fn staged_requires_an_explicit_workspace() {
        let kepik_home = tempdir().unwrap();
        let error = startup(kepik_home.path(), None, None, Some("staged"), None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires an explicit KEPIK_EFFECTS_WORKSPACE"),
            "{error}"
        );
    }

    #[test]
    fn workspace_without_the_staged_posture_is_refused() {
        let kepik_home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let error =
            startup(kepik_home.path(), None, None, None, Some(workspace.path())).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("KEPIK_EFFECTS_WORKSPACE requires KEPIK_EFFECTS=staged"),
            "{error}"
        );
    }

    #[test]
    fn staged_rejects_a_relative_workspace() {
        let kepik_home = tempdir().unwrap();
        let error = startup(
            kepik_home.path(),
            None,
            None,
            Some("staged"),
            Some(Path::new("relative/effects")),
        )
        .unwrap_err();
        assert!(error.to_string().contains("absolute"), "{error}");
    }

    #[test]
    fn staged_refuses_a_workspace_inside_the_repository() {
        let kepik_home = tempdir().unwrap();
        let repository = repository_root().expect("repository root is known at compile time");
        let workspace = repository.join("effects-config-test-should-not-exist");
        let error = startup(
            kepik_home.path(),
            None,
            None,
            Some("staged"),
            Some(&workspace),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("inside the Kepik repository"),
            "{error}"
        );
        assert!(
            !repository
                .join("effects-config-test-should-not-exist")
                .exists(),
            "validation must refuse before creating anything in the repository"
        );
    }

    #[test]
    fn staged_refuses_a_workspace_inside_home() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let workspace = home.path().join("effects");
        let error = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("staged"),
            Some(&workspace),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("inside the user's home directory"),
            "{error}"
        );
        assert!(!workspace.exists());
    }

    #[test]
    fn staged_refuses_a_workspace_inside_kepik_home() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let workspace = kepik_home.path().join("effects");
        let error = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("staged"),
            Some(&workspace),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("overlap the daemon state directory"),
            "{error}"
        );
    }

    #[test]
    fn staged_refuses_a_workspace_that_contains_kepik_home() {
        let parent = tempdir().unwrap();
        let kepik_home = parent.path().join("state");
        std::fs::create_dir(&kepik_home).unwrap();
        let home = tempdir().unwrap();
        let error = startup(
            &kepik_home,
            Some(home.path()),
            None,
            Some("staged"),
            Some(parent.path()),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("overlap the daemon state directory"),
            "{error}"
        );
    }

    #[test]
    fn staged_refuses_a_workspace_inside_a_git_repository() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let repository = tempdir().unwrap();
        std::fs::create_dir(repository.path().join(".git")).unwrap();
        let workspace = repository.path().join("effects");
        let error = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("staged"),
            Some(&workspace),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("inside a git repository"),
            "{error}"
        );
    }

    #[test]
    fn staged_refuses_a_non_empty_workspace() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        std::fs::write(workspace.path().join("existing.txt"), "keep").unwrap();
        let error = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("staged"),
            Some(workspace.path()),
        )
        .unwrap_err();
        assert!(error.to_string().contains("must be empty"), "{error}");
        assert!(workspace.path().join("existing.txt").exists());
    }

    #[test]
    fn staged_accepts_and_creates_a_fresh_workspace() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let parent = tempdir().unwrap();
        let workspace = parent.path().join("effects");
        let startup = startup(
            kepik_home.path(),
            Some(home.path()),
            None,
            Some("staged"),
            Some(&workspace),
        )
        .unwrap();
        assert_eq!(startup.effects, EffectsPosture::Staged);
        assert_eq!(
            startup.effects_workspace.as_deref(),
            Some(std::fs::canonicalize(&workspace).unwrap().as_path())
        );
        assert!(workspace.is_dir());
        assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 0);
    }

    #[test]
    fn staged_accepts_an_existing_empty_workspace_without_home() {
        let kepik_home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let startup = startup(
            kepik_home.path(),
            None,
            None,
            Some("staged"),
            Some(workspace.path()),
        )
        .unwrap();
        assert_eq!(startup.effects, EffectsPosture::Staged);
        assert!(startup.effects_workspace.is_some());
    }

    #[test]
    fn staged_cannot_be_combined_with_the_read_only_slice() {
        let kepik_home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let error = startup(
            kepik_home.path(),
            None,
            Some("1"),
            Some("staged"),
            Some(workspace.path()),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot be combined with KEPIK_EFFECTS=staged"),
            "{error}"
        );
    }

    #[test]
    fn mountinfo_unescapes_octal_sequences() {
        assert_eq!(
            unescape_mountinfo("/var/tmp/with\\040space\\011tab"),
            "/var/tmp/with space\ttab"
        );
        assert_eq!(unescape_mountinfo("/plain/path"), "/plain/path");
    }

    fn startup_exec_net(value: Option<&str>) -> io::Result<StartupConfig> {
        let kepik_home = tempdir().unwrap();
        StartupConfig::from_environment_with_deepthink(
            Some(kepik_home.path().as_os_str().to_owned()),
            None,
            Some(OsString::from("127.0.0.1:0")),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            value.map(OsString::from),
            None,
            None,
        )
    }

    #[test]
    fn exec_net_defaults_to_isolated() {
        let startup = startup_exec_net(None).unwrap();
        assert_eq!(startup.sandbox_exec_net, kepik_core::NetworkMode::Isolated);
    }

    #[test]
    fn exec_net_isolated_is_accepted() {
        let startup = startup_exec_net(Some("isolated")).unwrap();
        assert_eq!(startup.sandbox_exec_net, kepik_core::NetworkMode::Isolated);
    }

    #[test]
    fn exec_net_full_is_accepted_on_all_platforms() {
        let startup = startup_exec_net(Some("full")).unwrap();
        assert_eq!(startup.sandbox_exec_net, kepik_core::NetworkMode::Full);
    }

    #[test]
    fn unknown_exec_net_value_refuses_startup() {
        let error = startup_exec_net(Some("maybe")).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("KEPIK_EXEC_NET"), "{message}");
        assert!(message.contains("invalid"), "{message}");
    }

    #[test]
    fn allow_exec_net_value_refuses_startup() {
        let error = startup_exec_net(Some("allow")).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("KEPIK_EXEC_NET=allow is refused"),
            "{message}"
        );
        assert!(message.contains("enforcement backend"), "{message}");
    }

    fn startup_tools(value: Option<&str>) -> io::Result<StartupConfig> {
        let kepik_home = tempdir().unwrap();
        StartupConfig::from_environment_with_deepthink(
            Some(kepik_home.path().as_os_str().to_owned()),
            None,
            Some(OsString::from("127.0.0.1:0")),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            value.map(OsString::from),
            None,
        )
    }

    #[test]
    fn tools_default_to_read_only() {
        let startup = startup_tools(None).unwrap();
        assert!(startup.read_only_slice);
        assert_eq!(startup.effects, EffectsPosture::Off);
    }

    #[test]
    fn tools_read_is_accepted() {
        assert!(startup_tools(Some("read")).unwrap().read_only_slice);
        assert!(startup_tools(Some("read-only")).unwrap().read_only_slice);
    }

    #[test]
    fn tools_off_restores_the_rejecting_host() {
        assert!(!startup_tools(Some("off")).unwrap().read_only_slice);
        assert!(!startup_tools(Some("none")).unwrap().read_only_slice);
    }

    #[test]
    fn unknown_tools_value_is_a_startup_error() {
        let error = startup_tools(Some("write")).unwrap_err();
        assert!(
            error.to_string().contains("KEPIK_TOOLS must be one of"),
            "{error}"
        );
    }

    #[test]
    fn subagents_gate_parse_table_defaults_off_and_accepts_the_spine_vocabulary() {
        assert!(!parse_subagents_flag(None).unwrap(), "unset must be OFF");
        for value in ["0", "false", "off", "no", "FALSE", " off ", ""] {
            assert!(
                !parse_subagents_flag(Some(OsString::from(value))).unwrap(),
                "{value:?} must be OFF"
            );
        }
        for value in ["1", "true", "on", "yes", "TRUE", " on "] {
            assert!(
                parse_subagents_flag(Some(OsString::from(value))).unwrap(),
                "{value:?} must be ON"
            );
        }
    }

    #[test]
    fn unknown_subagents_value_is_an_invalid_input_startup_error_naming_the_flag() {
        for value in ["2", "enabled", "maybe", "on!"] {
            let error = parse_subagents_flag(Some(OsString::from(value))).expect_err(value);
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{value:?}");
            assert!(
                error.to_string().contains("KEPIK_SUBAGENTS"),
                "{value:?} produced a refusal without the variable name: {error}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_subagents_value_is_an_error_not_unset() {
        use std::os::unix::ffi::OsStrExt;

        let error = parse_subagents_flag(Some(std::ffi::OsStr::from_bytes(b"\xff").to_owned()))
            .expect_err("a non-Unicode KEPIK_SUBAGENTS must fail startup");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(
            error.to_string().contains("KEPIK_SUBAGENTS"),
            "startup error must name the flag, got: {error}"
        );
    }

    #[test]
    fn legacy_read_only_slice_zero_disables_tools() {
        let kepik_home = tempdir().unwrap();
        let startup = startup(kepik_home.path(), None, Some("0"), None, None).unwrap();
        assert!(!startup.read_only_slice);
    }

    #[test]
    fn staged_rejects_tools_off() {
        let kepik_home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let error = StartupConfig::from_environment_with_deepthink(
            Some(kepik_home.path().as_os_str().to_owned()),
            None,
            Some(OsString::from("127.0.0.1:0")),
            None,
            Some(OsString::from("staged")),
            Some(workspace.path().as_os_str().to_owned()),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(OsString::from("off")),
            None,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("KEPIK_TOOLS=off cannot be combined with KEPIK_EFFECTS=staged"),
            "{error}"
        );
    }

    #[test]
    fn loopback_config_reports_mcp_disabled_and_isolated_network() {
        let config = DaemonConfig::loopback(tempdir().unwrap().path());
        assert!(config.mcp_disabled());
        assert_eq!(config.sandbox_exec_net(), kepik_core::NetworkMode::Isolated);
        #[cfg(windows)]
        assert_eq!(config.sandbox_status().kind, "windows_mxc");
        #[cfg(not(any(windows, target_os = "linux")))]
        assert!(!config.sandbox_status().available);
        #[cfg(target_os = "linux")]
        assert_eq!(config.sandbox_status().kind, "bubblewrap");
    }

    #[test]
    fn mcp_stdio_flag_defaults_off_and_refuses_unknown_values() {
        assert!(!parse_mcp_stdio_flag(None).unwrap());
        for value in ["0", "false", "off", "FALSE", " Off "] {
            assert!(
                !parse_mcp_stdio_flag(Some(OsString::from(value))).unwrap(),
                "{value}"
            );
        }
        for value in ["1", "true", "on", "TRUE", " On "] {
            assert!(
                parse_mcp_stdio_flag(Some(OsString::from(value))).unwrap(),
                "{value}"
            );
        }
        // Present-but-invalid values are startup errors, never a silent
        // fallback to either posture.
        for value in ["", "yes", "enabled", "2"] {
            let error = parse_mcp_stdio_flag(Some(OsString::from(value))).unwrap_err();
            assert!(error.to_string().contains("KEPIK_MCP_STDIO"), "{error}");
        }
    }

    #[test]
    fn startup_mcp_stdio_defaults_to_disabled_and_opts_in_explicitly() {
        let kepik_home = tempdir().unwrap();
        let startup = |mcp_stdio: Option<&str>| {
            StartupConfig::from_environment(
                Some(kepik_home.path().as_os_str().to_owned()),
                None,
                Some(OsString::from("127.0.0.1:0")),
                None,
                None,
                None,
                mcp_stdio.map(OsString::from),
            )
        };
        // Absent and explicit false values preserve the quarantine.
        for value in [None, Some("0"), Some("false"), Some("off")] {
            assert!(startup(value).unwrap().mcp_disabled, "{value:?}");
        }
        // Only an explicit true value lifts it.
        for value in [Some("1"), Some("true"), Some("on")] {
            assert!(!startup(value).unwrap().mcp_disabled, "{value:?}");
        }
        let invalid = startup(Some("maybe")).unwrap_err();
        assert!(invalid.to_string().contains("KEPIK_MCP_STDIO"), "{invalid}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_volume_checks_reject_network_devices_and_ambiguous_types() {
        use windows_sys::Win32::System::WindowsProgramming::{
            DRIVE_CDROM, DRIVE_FIXED, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, DRIVE_REMOTE,
            DRIVE_REMOVABLE, DRIVE_UNKNOWN,
        };
        for kind in [DRIVE_FIXED, DRIVE_REMOVABLE, DRIVE_RAMDISK] {
            windows_drive_kind(kind).unwrap();
        }
        assert!(windows_drive_kind(DRIVE_REMOTE)
            .unwrap_err()
            .to_string()
            .contains("network drives"));
        for kind in [DRIVE_UNKNOWN, DRIVE_NO_ROOT_DIR, DRIVE_CDROM, 99] {
            assert!(windows_drive_kind(kind).is_err());
        }
        for path in [r"C:\local", r"\\?\C:\local"] {
            require_disk_path(Path::new(path)).unwrap();
        }
        for path in [
            r"C:relative",
            r"\rooted",
            r"\\host\share",
            r"\\?\UNC\host\share",
            r"\\.\C:\device",
            "C:\\nul\0tail",
        ] {
            assert!(require_disk_path(Path::new(path)).is_err(), "{path:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_protected_roots_match_case_and_verbatim_aliases_before_creation() {
        let root = tempdir().unwrap();
        let state = root.path().join("FutureState");
        let alias = root
            .path()
            .canonicalize()
            .unwrap()
            .join("futurestate")
            .join("new");
        let err = resolve_effects_workspace(&alias, &state, None).unwrap_err();
        assert!(err.to_string().contains("KEPIK_HOME"), "{err}");
        let err = resolve_scratch_root(&alias, Some(&state), None).unwrap_err();
        assert!(err.to_string().contains("user's home directory"), "{err}");
        assert!(reject_legacy_home(&alias, Some(&state)).is_err());
        let err = resolve_scratch_root(&alias, None, Some(&state)).unwrap_err();
        assert!(err.to_string().contains("~/.kern"), "{err}");
        let legacy = root.path().join(".KeRn").join("new");
        assert!(reject_legacy_home(&legacy, None).is_err());
        let err = resolve_scratch_root(&legacy, None, None).unwrap_err();
        assert!(err.to_string().contains("~/.kern"), "{err}");
        assert!(!legacy.exists());
        assert!(!alias.exists());
    }

    #[test]
    fn staged_workspace_filesystem_type_is_local() {
        let workspace = tempdir().unwrap();
        let filesystem = filesystem_type(workspace.path()).unwrap();
        assert!(
            !NETWORK_FILESYSTEM_TYPES.contains(&filesystem.as_str()),
            "temporary directory unexpectedly reported a network filesystem: {filesystem}"
        );
    }

    fn startup_dt(
        kepik_home: &Path,
        home: Option<&Path>,
        deepthink_enabled: Option<&str>,
        deepthink_effort: Option<&str>,
        scratch_root: Option<&Path>,
    ) -> io::Result<StartupConfig> {
        StartupConfig::from_environment_with_deepthink(
            Some(kepik_home.as_os_str().to_owned()),
            home.map(|path| path.as_os_str().to_owned()),
            Some(OsString::from("127.0.0.1:0")),
            None,
            None,
            None,
            deepthink_enabled.map(OsString::from),
            deepthink_effort.map(OsString::from),
            scratch_root.map(|path| path.as_os_str().to_owned()),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }

    fn startup_dt_controller(
        kepik_home: &Path,
        deepthink_enabled: Option<&str>,
        controller: Option<&str>,
        scratch_root: Option<&Path>,
        evidence_workspace: Option<&Path>,
        evidence_files: Option<&str>,
    ) -> io::Result<StartupConfig> {
        let home = tempdir()?;
        StartupConfig::from_environment_with_deepthink(
            Some(kepik_home.as_os_str().to_owned()),
            Some(home.path().as_os_str().to_owned()),
            Some(OsString::from("127.0.0.1:0")),
            None,
            None,
            None,
            deepthink_enabled.map(OsString::from),
            None,
            scratch_root.map(|path| path.as_os_str().to_owned()),
            controller.map(OsString::from),
            evidence_workspace.map(|path| path.as_os_str().to_owned()),
            evidence_files.map(OsString::from),
            None,
            None,
            None,
            None,
        )
    }

    #[test]
    fn approval_timeout_defaults_to_300s() {
        assert_eq!(
            parse_approval_timeout(None).unwrap(),
            Duration::from_secs(300)
        );
        assert_eq!(
            startup_dt_from_timeout(None).unwrap(),
            Duration::from_secs(300)
        );
    }

    fn startup_dt_from_timeout(value: Option<&str>) -> io::Result<Duration> {
        let state = tempdir().unwrap();
        StartupConfig::from_environment_with_deepthink(
            Some(state.path().as_os_str().to_owned()),
            None,
            Some(OsString::from("127.0.0.1:0")),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            value.map(OsString::from),
            None,
            None,
            None,
        )
        .map(|startup| startup.approval_timeout)
    }

    #[test]
    fn approval_timeout_accepts_valid_override() {
        assert_eq!(
            startup_dt_from_timeout(Some("60")).unwrap(),
            Duration::from_secs(60)
        );
        assert_eq!(
            startup_dt_from_timeout(Some("5")).unwrap(),
            Duration::from_secs(5)
        );
        assert_eq!(
            startup_dt_from_timeout(Some(" 86400 ")).unwrap(),
            Duration::from_secs(86_400)
        );
    }

    #[test]
    fn approval_timeout_rejects_zero_text_negative_and_out_of_range() {
        for value in ["0", "", "abc", "-5", "4", "86401", "1.5", "5s"] {
            let error = startup_dt_from_timeout(Some(value)).expect_err(value);
            assert!(
                error.to_string().contains("KEPIK_APPROVAL_TIMEOUT_S"),
                "value {value:?} produced a refusal without the variable name: {error}"
            );
        }
    }

    #[test]
    fn approval_timeout_setter_is_bounded() {
        let mut config = DaemonConfig::loopback(tempdir().unwrap().path());
        assert_eq!(config.approval_timeout_secs(), 300);
        config
            .set_approval_timeout(Duration::from_secs(20))
            .unwrap();
        assert_eq!(config.approval_timeout(), Duration::from_secs(20));
        assert!(config.set_approval_timeout(Duration::ZERO).is_err());
        assert!(config
            .set_approval_timeout(Duration::from_millis(1500))
            .is_err());
        assert!(config
            .set_approval_timeout(Duration::from_secs(86_401))
            .is_err());
    }

    #[test]
    fn deepthink_config_defaults_off_and_d0() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let cfg = startup_dt(kepik_home.path(), Some(home.path()), None, None, None).unwrap();
        assert!(!cfg.deepthink_enabled);
        assert_eq!(cfg.deepthink_effort, DeepThinkEffort::D0);
        assert_eq!(cfg.scratch_root, None);
        assert_eq!(cfg.effects, EffectsPosture::Off);
    }

    #[test]
    fn deepthink_config_parses_explicit_effort_and_disposable_scratch_root() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();
        let scratch = tempdir().unwrap();
        for (raw, expected) in [
            ("D0", DeepThinkEffort::D0),
            ("d1", DeepThinkEffort::D1),
            ("D2", DeepThinkEffort::D2),
            ("d3", DeepThinkEffort::D3),
        ] {
            let cfg = startup_dt(
                kepik_home.path(),
                Some(home.path()),
                Some("1"),
                Some(raw),
                Some(scratch.path()),
            )
            .unwrap();
            assert!(cfg.deepthink_enabled);
            assert_eq!(cfg.deepthink_effort, expected);
            assert_eq!(
                cfg.scratch_root.as_deref(),
                Some(std::fs::canonicalize(scratch.path()).unwrap().as_path())
            );
        }
    }

    #[test]
    fn deepthink_config_rejects_invalid_bool_and_effort_fail_closed() {
        let kepik_home = tempdir().unwrap();
        let err = startup_dt(kepik_home.path(), None, Some("maybe"), None, None).unwrap_err();
        assert!(err.to_string().contains("KEPIK_DEEPTHINK must be"), "{err}");

        let err = startup_dt(kepik_home.path(), None, Some("1"), Some("D4"), None).unwrap_err();
        assert!(
            err.to_string().contains("KEPIK_DEEPTHINK_EFFORT must be"),
            "{err}"
        );
    }

    #[test]
    fn deepthink_controller_is_off_by_default_and_requires_deepthink_and_scratch() {
        let kepik_home = tempdir().unwrap();
        let scratch = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let default = startup_dt(
            kepik_home.path(),
            None,
            Some("1"),
            None,
            Some(scratch.path()),
        )
        .unwrap();
        assert!(!default.deepthink_controller);
        assert!(default.deepthink_evidence_workspace.is_none());

        let err = startup_dt_controller(kepik_home.path(), None, Some("1"), None, None, None)
            .unwrap_err();
        assert!(
            err.to_string().contains("requires KEPIK_DEEPTHINK=1"),
            "{err}"
        );

        let err = startup_dt_controller(kepik_home.path(), Some("1"), Some("1"), None, None, None)
            .unwrap_err();
        assert!(
            err.to_string().contains("KEPIK_DEEPTHINK_SCRATCH_ROOT"),
            "{err}"
        );

        let err = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            Some("maybe"),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("KEPIK_DEEPTHINK_CONTROLLER must be"),
            "{err}"
        );

        let opted_in = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            Some("1"),
            Some(scratch.path()),
            Some(workspace.path()),
            Some("evidence.txt"),
        );
        if !cfg!(target_os = "linux") {
            assert_evidence_unavailable(opted_in.unwrap_err());
            return;
        }
        let opted_in = opted_in.unwrap();
        assert!(opted_in.deepthink_enabled);
        assert!(opted_in.deepthink_controller);
        let binding = opted_in.deepthink_evidence_workspace.unwrap();
        assert_eq!(
            binding.reader.workspace_root(),
            workspace.path().canonicalize().unwrap().as_path()
        );
        assert_eq!(opted_in.deepthink_evidence_files, ["evidence.txt"]);
    }

    /// w33 — the controller requires an explicit, non-empty, bounded list of
    /// workspace-relative evidence files. There is no scan and no fallback, so
    /// a controller opt-in with no selection is refused at startup.
    #[test]
    fn deepthink_controller_requires_an_explicit_evidence_selection() {
        let kepik_home = tempdir().unwrap();
        let scratch = tempdir().unwrap();
        let workspace = tempdir().unwrap();

        let err = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            Some("1"),
            Some(scratch.path()),
            Some(workspace.path()),
            None,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("KEPIK_DEEPTHINK_EVIDENCE_FILES"),
            "{err}"
        );

        let err = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            Some("1"),
            Some(scratch.path()),
            Some(workspace.path()),
            Some("   "),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("KEPIK_DEEPTHINK_EVIDENCE_FILES"),
            "{err}"
        );

        // An evidence selection without the controller opt-in is refused too:
        // the selection exists only for this feature.
        let err = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            None,
            Some(scratch.path()),
            Some(workspace.path()),
            Some("evidence.txt"),
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("requires KEPIK_DEEPTHINK_CONTROLLER=1"),
            "{err}"
        );

        let err = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            Some("1"),
            Some(scratch.path()),
            None,
            Some("evidence.txt"),
        )
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("KEPIK_DEEPTHINK_EVIDENCE_WORKSPACE"));

        let err = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            None,
            Some(scratch.path()),
            Some(workspace.path()),
            None,
        )
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("requires KEPIK_DEEPTHINK_CONTROLLER=1"));

        // Selection is independent of whether the platform can pin the reader.
        let names = "evidence.txt, notes.md ,evidence.txt";
        assert_eq!(
            parse_deepthink_evidence_files(Some(names.into())).unwrap(),
            ["evidence.txt", "notes.md"]
        );
        let selected = startup_dt_controller(
            kepik_home.path(),
            Some("1"),
            Some("1"),
            Some(scratch.path()),
            Some(workspace.path()),
            Some(names),
        );
        if cfg!(target_os = "linux") {
            assert_eq!(
                selected.unwrap().deepthink_evidence_files,
                ["evidence.txt", "notes.md"]
            );
        } else {
            assert_evidence_unavailable(selected.unwrap_err());
        }
    }

    fn assert_evidence_unavailable(error: io::Error) {
        assert_eq!(
            error.to_string(),
            "rooted DeepThink evidence reads are not available on this platform"
        );
    }

    #[test]
    fn deepthink_evidence_workspace_rejects_protected_root_overlap() {
        let test_root = tempdir().unwrap();
        let home = test_root.path().join("fixture-home");
        let state = test_root.path().join("fixture-daemon-state");
        let scratch = test_root.path().join("fixture-scratch");
        let protected = [
            state.clone(),
            home.join(NATIVE_HOME_NAME),
            home.join(LEGACY_HOME_NAME),
            scratch.clone(),
        ];
        for root in &protected {
            std::fs::create_dir_all(root.join("nested")).unwrap();
            for workspace in [
                root.clone(),
                root.join("nested"),
                root.parent().unwrap().to_owned(),
            ] {
                let error = ensure_deepthink_evidence_disjoint(
                    &workspace.canonicalize().unwrap(),
                    &state,
                    &home,
                    &scratch,
                )
                .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "DeepThink evidence workspace overlaps protected state or scratch"
                );
                let binding =
                    DeepThinkEvidenceWorkspace::bind(&workspace, &state, Some(&home), &scratch)
                        .unwrap_err();
                if cfg!(target_os = "linux") {
                    assert_eq!(binding.to_string(), error.to_string());
                } else {
                    assert_evidence_unavailable(binding);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn deepthink_evidence_workspace_refuses_a_stale_reader_with_the_same_path() {
        let fixture = tempdir().unwrap();
        let workspace = fixture.path().canonicalize().unwrap().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let reader = kepik_core::FsTool::new(&workspace).unwrap();
        let original = evidence_workspace_identity(&workspace).unwrap();
        verify_bound_evidence_workspace(&workspace, original, &reader).unwrap();

        std::fs::rename(&workspace, fixture.path().join("previous")).unwrap();
        std::fs::create_dir(&workspace).unwrap();
        let replacement = evidence_workspace_identity(&workspace).unwrap();
        assert_ne!(original, replacement);
        assert_eq!(reader.workspace_root(), workspace.as_path());
        assert_eq!(reader.bound_root_identity().unwrap(), original);

        // Both pathname checks agree with the supplied identity, but the
        // reader is still attached to the first directory.
        let error = verify_bound_evidence_workspace(&workspace, replacement, &reader).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            "DeepThink evidence workspace changed during configuration"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn deepthink_evidence_workspace_reuses_its_reader_and_rechecks_aliases() {
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();
        let scratch = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let selected_workspace = workspace.path().join("selected-workspace");
        std::fs::create_dir(&selected_workspace).unwrap();
        let alias = home.path().join("workspace-alias");
        std::os::unix::fs::symlink(&selected_workspace, &alias).unwrap();
        let binding = DeepThinkEvidenceWorkspace::bind(
            &alias,
            state.path(),
            Some(home.path()),
            scratch.path(),
        )
        .unwrap();
        let reader = binding
            .for_session(&selected_workspace, state.path(), scratch.path())
            .unwrap();
        assert!(Arc::ptr_eq(&reader, &binding.reader));

        for protected_alias in [
            state.path().join("sessions"),
            home.path().join(NATIVE_HOME_NAME),
            home.path().join(LEGACY_HOME_NAME),
        ] {
            std::os::unix::fs::symlink(&selected_workspace, &protected_alias).unwrap();
            let Err(error) = binding.for_session(&alias, state.path(), scratch.path()) else {
                panic!("a new protected alias must refuse evidence admission");
            };
            assert_eq!(
                error.to_string(),
                "DeepThink evidence workspace overlaps protected state or scratch"
            );
            std::fs::remove_file(protected_alias).unwrap();
        }

        std::fs::rename(&selected_workspace, workspace.path().join("previous")).unwrap();
        std::fs::create_dir(&selected_workspace).unwrap();
        assert!(binding
            .for_session(&selected_workspace, state.path(), scratch.path())
            .is_err());
    }

    /// w33 — every selected name must stay inside the workspace: no absolute
    /// path, no parent traversal, no hidden (dot-prefixed) component, and no
    /// credential/key basename.
    #[test]
    fn deepthink_evidence_selection_refuses_unsafe_names() {
        for name in [
            "/etc/passwd",
            "../outside.txt",
            "docs/../../outside.txt",
            ".env",
            ".ssh/id_ed25519",
            "docs/.hidden.txt",
            "id_rsa",
            "credentials",
            "docs/credentials.json",
        ] {
            let error = validate_deepthink_evidence_name(name).expect_err(name);
            assert!(
                error.to_string().contains("KEPIK_DEEPTHINK_EVIDENCE_FILES"),
                "name {name:?} produced a refusal without the variable name: {error}"
            );
        }
        for name in ["evidence.txt", "docs/notes.md", "a/b/c/report.md"] {
            validate_deepthink_evidence_name(name).expect(name);
        }
    }

    #[test]
    fn deepthink_selector_diagnostics_do_not_disclose_rejected_paths() {
        for name in [
            "/private-marker/secret.txt".to_owned(),
            "../private-marker/secret.txt".to_owned(),
            "private-marker/.env".to_owned(),
            "private-marker/credentials.json".to_owned(),
            format!("private-marker/{}", "x".repeat(512)),
            "private-marker/secret\0.txt".to_owned(),
        ] {
            let message = validate_deepthink_evidence_name(&name)
                .unwrap_err()
                .to_string();
            assert!(message.contains("KEPIK_DEEPTHINK_EVIDENCE_FILES"));
            assert!(!message.contains("private-marker"));
            let message = parse_deepthink_evidence_files(Some(name.into()))
                .unwrap_err()
                .to_string();
            assert!(!message.contains("private-marker"));
        }
    }

    /// w33 — the programmatic evidence-selection API validates the same names,
    /// refuses a selection without the controller opt-in, and is cleared when
    /// the controller opt-in is withdrawn.
    #[test]
    fn deepthink_evidence_selection_api_fails_closed() {
        let state = tempdir().unwrap();
        let home = tempdir().unwrap();
        let scratch = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        assert!(config.deepthink_evidence_files().is_empty());

        // A selection without the controller opt-in is refused.
        let error = config
            .configure_deepthink_evidence_files(vec!["evidence.txt".to_owned()])
            .expect_err("selection without the controller opt-in");
        assert!(error.to_string().contains("controller opt-in"), "{error}");

        // Supply the fixture prerequisites directly without probing live HOME.
        config.deepthink_enabled = true;
        config.scratch_root = Some(scratch.path().to_owned());
        config.configure_deepthink_controller(true).unwrap();
        let error = config
            .configure_deepthink_evidence_files(vec!["evidence.txt".to_owned()])
            .expect_err("selection without a bound workspace");
        assert!(error.to_string().contains("configured evidence workspace"));
        let binding = config.configure_deepthink_evidence_workspace(workspace.path(), home.path());
        if !cfg!(target_os = "linux") {
            // The Windows capability rechecks paths but has no pinned identity.
            // A failed bind must never authorize the subsequent selection.
            assert_evidence_unavailable(binding.unwrap_err());
            assert!(config.deepthink_evidence_workspace.is_none());
            let error = config
                .configure_deepthink_evidence_files(vec!["evidence.txt".to_owned()])
                .unwrap_err();
            assert!(error.to_string().contains("configured evidence workspace"));
            assert!(config.deepthink_evidence_files().is_empty());
            config.configure_deepthink(false, "D0", None).unwrap();
            assert!(!config.deepthink_controller_enabled());
            return;
        }
        binding.unwrap();
        config
            .configure_deepthink_evidence_files(vec![
                "evidence.txt".to_owned(),
                "notes.md".to_owned(),
            ])
            .unwrap();
        assert_eq!(
            config.deepthink_evidence_files(),
            ["evidence.txt".to_owned(), "notes.md".to_owned()]
        );

        // An unsafe name is refused and leaves the previous selection intact.
        let error = config
            .configure_deepthink_evidence_files(vec!["../escape.txt".to_owned()])
            .expect_err("traversal");
        assert!(
            error.to_string().contains("KEPIK_DEEPTHINK_EVIDENCE_FILES"),
            "{error}"
        );
        assert_eq!(config.deepthink_evidence_files().len(), 2);

        // The list is bounded.
        let too_many: Vec<String> = (0..=DEEPTHINK_EVIDENCE_FILES_MAX)
            .map(|index| format!("file-{index}.txt"))
            .collect();
        let error = config
            .configure_deepthink_evidence_files(too_many)
            .expect_err("unbounded list");
        assert!(error.to_string().contains("at most"), "{error}");

        // Disabling DeepThink clears the opt-in, binding, and selection.
        config.configure_deepthink(false, "D0", None).unwrap();
        assert!(!config.deepthink_controller_enabled());
        assert!(config.deepthink_evidence_workspace.is_none());
        assert!(config.deepthink_evidence_files().is_empty());
    }

    #[test]
    fn deepthink_scratch_root_rejects_home_repo_git_and_legacy_kern() {
        let kepik_home = tempdir().unwrap();
        let home = tempdir().unwrap();

        // Inside $HOME
        let in_home = home.path().join("dt-scratch");
        let err = startup_dt(
            kepik_home.path(),
            Some(home.path()),
            Some("1"),
            Some("D2"),
            Some(&in_home),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("user's home directory"),
            "expected home rejection, got: {err}"
        );

        // Inside ~/.kern
        let in_legacy = home.path().join(".kern").join("scratch");
        let err = startup_dt(
            kepik_home.path(),
            Some(home.path()),
            Some("1"),
            Some("D2"),
            Some(&in_legacy),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("~/.kern"),
            "expected ~/.kern rejection, got: {err}"
        );

        // Inside compile-time repository
        let repo = repository_root().expect("repository root known at compile time");
        let in_repo = repo.join("dt-scratch-should-never-exist");
        let err = startup_dt(
            kepik_home.path(),
            Some(home.path()),
            Some("1"),
            Some("D2"),
            Some(&in_repo),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("Kepik repository"),
            "expected repo rejection, got: {err}"
        );

        // Inside an arbitrary git checkout
        let git_repo = tempdir().unwrap();
        std::fs::create_dir(git_repo.path().join(".git")).unwrap();
        let in_git = git_repo.path().join("scratch");
        let err = startup_dt(
            kepik_home.path(),
            Some(home.path()),
            Some("1"),
            Some("D2"),
            Some(&in_git),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("git repository"),
            "expected git repo rejection, got: {err}"
        );
    }

    #[test]
    fn first_party_route_binds_without_altering_builtin_default_model() {
        assert_eq!(BUILTIN_DEFAULT_MODEL, "gemini-4-neon");
        let dir = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(dir.path());
        assert!(config.first_party_route().is_none());

        let route = crate::provider_routes::resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some("anthropic".into()),
            "ANTHROPIC_API_KEY" => Some("sk-ant-config-test".into()),
            "KEPIK_ANTHROPIC_BASE_URL" => Some("http://127.0.0.1:19090/v1/messages".into()),
            _ => None,
        })
        .unwrap()
        .unwrap();

        config.set_first_party_route(route);
        let bound = config.first_party_route().expect("route should be bound");
        assert_eq!(
            bound.provider(),
            crate::provider_routes::NativeProvider::Anthropic
        );
        assert_eq!(config.provider_base_url, "http://127.0.0.1:19090");
        assert_eq!(config.provider_api_key, "sk-ant-config-test");
        assert_eq!(bound.endpoint_url(), "http://127.0.0.1:19090/v1/messages");
    }
}

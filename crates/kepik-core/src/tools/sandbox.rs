//! Fail-closed process sandbox planning. Planning never enables daemon effects.
//!
//! Commands start in the workspace. Windows MXC may receive an additional
//! explicit grant for local folders. Host-filtered networking is unsupported
//! until an enforcement backend exists. The planner refuses `Allow`.

use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    Isolated,
    /// Reserved for a host allowlist enforced by a future network backend.
    /// The current planner refuses this mode, including per-call overrides.
    Allow,
    Full,
    /// Invalid environment configuration, retained for the infallible legacy
    /// `from_env` reporting API. Construction/planning always refuse it.
    Invalid,
}

impl NetworkMode {
    pub fn parse(value: Option<&str>) -> io::Result<Self> {
        match value.map(str::to_ascii_lowercase).as_deref() {
            None | Some("isolated") => Ok(Self::Isolated),
            Some("allow") => Ok(Self::Allow),
            Some("full") => Ok(Self::Full),
            _ => Err(io::Error::new(
                ErrorKind::InvalidInput,
                "unknown KEPIK_EXEC_NET value; expected isolated, allow, or full",
            )),
        }
    }

    pub fn try_from_env() -> io::Result<Self> {
        match env::var("KEPIK_EXEC_NET") {
            Ok(value) => Self::parse(Some(&value)),
            Err(env::VarError::NotPresent) => Self::parse(None),
            Err(env::VarError::NotUnicode(_)) => Err(io::Error::new(
                ErrorKind::InvalidInput,
                "KEPIK_EXEC_NET is not valid Unicode",
            )),
        }
    }

    pub fn from_env() -> Self {
        Self::try_from_env().unwrap_or(Self::Invalid)
    }

    fn validate(self) -> io::Result<()> {
        match self {
            Self::Isolated | Self::Full => Ok(()),
            Self::Allow => Err(io::Error::new(
                ErrorKind::Unsupported,
                "host-allowlisted networking requires an enforcement backend; no process was started",
            )),
            Self::Invalid => Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid KEPIK_EXEC_NET configuration",
            )),
        }
    }
}

/// Windows command execution mode.
///
/// - `IsolatedMxc`: runs commands inside Microsoft's MXC `ProcessContainer`
///   sandbox (used by default / Auto mode).
/// - `TrustedHost`: runs PowerShell directly on the host with a Win32 Job
///   Object for process-tree termination (used for Full Access or explicitly
///   user-approved boundary-crossing commands).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowsExecutionMode {
    #[default]
    IsolatedMxc,
    TrustedHost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxStatus {
    pub available: bool,
    pub kind: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub kepik_home: PathBuf,
    pub network: NetworkMode,
}

#[derive(Debug, Clone)]
pub struct SandboxConfig {
    workspace: PathBuf,
    kepik_home: PathBuf,
    bwrap: Option<PathBuf>,
    #[cfg(windows)]
    native: bool,
    windows_mode: WindowsExecutionMode,
    network: NetworkMode,
    /// A separate grant. The workspace stays pinned to the selected project.
    #[cfg(windows)]
    machine: Option<std::sync::Arc<super::machine::MachineAccess>>,
}

// No host /etc tree, user homes, /run, /var, or host temporary directory.
const RUNTIME_DIRS: &[&str] = &["/usr", "/bin", "/sbin", "/lib", "/lib64"];

impl SandboxStatus {
    #[cfg(windows)]
    pub fn windows() -> Self {
        super::windows_exec::status()
    }

    /// Availability probe for the mode actually configured: the Full
    /// policy is qualified on its own MXC probe, not inferred from the
    /// isolated one.
    #[cfg(windows)]
    pub fn windows_for_mode(mode: NetworkMode) -> Self {
        super::windows_exec::status_for(mode)
    }

    /// Full access uses the host shell even when MXC is unavailable.
    #[cfg(windows)]
    pub fn windows_trusted_host() -> Self {
        super::windows_exec::trusted_status()
    }

    /// A process supervisor alone cannot enforce workspace or network isolation.
    pub fn for_bwrap(binary: Option<&Path>) -> Self {
        if !cfg!(target_os = "linux") {
            return Self {
                available: false,
                kind: "unsupported".into(),
                reason: Some(
                    "The bubblewrap launcher requires Linux. No host fallback is allowed.".into(),
                ),
            };
        }
        match binary {
            Some(path) if path.is_file() => SandboxStatus {
                available: true,
                kind: "bubblewrap".into(),
                reason: None,
            },
            Some(_) => SandboxStatus {
                available: false,
                kind: "bubblewrap".into(),
                reason: Some("configured bubblewrap executable is not a file".into()),
            },
            None => SandboxStatus {
                available: false,
                kind: "bubblewrap".into(),
                reason: Some("bubblewrap is not available on PATH".into()),
            },
        }
    }
}

impl SandboxConfig {
    pub fn detect(
        workspace: impl AsRef<Path>,
        kepik_home: impl AsRef<Path>,
        network: NetworkMode,
    ) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let mut config = Self::with_bwrap(workspace, kepik_home, None, network)?;
            config.native = true;
            Ok(config)
        }
        #[cfg(not(windows))]
        Self::with_bwrap(workspace, kepik_home, find_on_path("bwrap"), network)
    }

    pub fn with_bwrap(
        workspace: impl AsRef<Path>,
        kepik_home: impl AsRef<Path>,
        bwrap: Option<PathBuf>,
        network: NetworkMode,
    ) -> io::Result<Self> {
        network.validate()?;
        let workspace = fs::canonicalize(workspace)?;
        let kepik_home = fs::canonicalize(kepik_home)?;
        validate_roots(&workspace, &kepik_home)?;
        // In particular, do not create or mount sessions/lemmas in daemon state.
        Ok(Self {
            workspace,
            kepik_home,
            bwrap,
            #[cfg(windows)]
            native: false,
            windows_mode: WindowsExecutionMode::IsolatedMxc,
            network,
            #[cfg(windows)]
            machine: None,
        })
    }

    /// Configure the Windows execution mode (`IsolatedMxc` vs `TrustedHost`).
    pub fn with_windows_execution_mode(mut self, mode: WindowsExecutionMode) -> Self {
        self.windows_mode = mode;
        #[cfg(windows)]
        if mode == WindowsExecutionMode::TrustedHost {
            self.native = true;
        }
        self
    }

    /// Enable direct trusted-host PowerShell execution on Windows (for Full
    /// Access mode or user-approved boundary-crossing commands).
    pub fn with_trusted_host(self) -> Self {
        self.with_windows_execution_mode(WindowsExecutionMode::TrustedHost)
    }

    /// Active Windows execution mode for this sandbox configuration.
    pub fn windows_execution_mode(&self) -> WindowsExecutionMode {
        self.windows_mode
    }

    /// Detect a sandbox configured for direct trusted-host execution on Windows
    /// (Full Access mode). On non-Windows platforms this falls back to normal
    /// `detect` with `NetworkMode::Full`.
    pub fn detect_trusted_host(
        workspace: impl AsRef<Path>,
        kepik_home: impl AsRef<Path>,
    ) -> io::Result<Self> {
        Ok(Self::detect(workspace, kepik_home, NetworkMode::Full)?.with_trusted_host())
    }

    /// The project supplies cwd, scratch, tool home and evidence. Only the
    /// native file policy can be extended to local volumes. A bind of /
    /// would shadow bubblewrap's private mounts and expose daemon state.
    pub fn detect_machine(
        workspace: impl AsRef<Path>,
        kepik_home: impl AsRef<Path>,
        network: NetworkMode,
    ) -> io::Result<Self> {
        let config = Self::detect(workspace, kepik_home, network)?;
        let grant = super::machine::MachineAccess::new(&config.kepik_home)?;
        config.with_machine_access(std::sync::Arc::new(grant))
    }

    pub(super) fn with_machine_access(
        self,
        grant: std::sync::Arc<super::machine::MachineAccess>,
    ) -> io::Result<Self> {
        #[cfg(windows)]
        {
            grant.validate_project(&self.workspace)?;
            Ok(Self {
                machine: Some(grant),
                ..self
            })
        }
        #[cfg(not(windows))]
        {
            let _ = grant;
            Err(io::Error::new(
                ErrorKind::Unsupported,
                "Machine commands require Windows MXC. Use project commands on this platform.",
            ))
        }
    }

    /// Binary presence only, not a successful namespace/platform qualification.
    /// Execution must treat every bubblewrap setup failure as a failure, never
    /// retry the command on the host.
    pub fn status(&self) -> SandboxStatus {
        #[cfg(windows)]
        if self.native {
            if self.windows_mode == WindowsExecutionMode::TrustedHost {
                if self.network != NetworkMode::Full {
                    return SandboxStatus {
                        available: false,
                        kind: "windows_trusted_host".into(),
                        reason: Some("Direct Windows commands require full network access.".into()),
                    };
                }
                return super::windows_exec::trusted_status();
            }
            return SandboxStatus::windows_for_mode(self.network);
        }
        SandboxStatus::for_bwrap(self.bwrap.as_deref())
    }

    // Only the supervisor can launch MXC or TrustedHost PowerShell. In
    // particular, stdio workers and MCP must never obtain a host command from
    // a Windows plan.
    #[cfg(windows)]
    pub(super) fn plan_exec(
        &self,
        command: &str,
        network: NetworkMode,
    ) -> io::Result<super::windows_exec::Plan> {
        if !self.native {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Windows project commands require isolated MXC execution",
            ));
        }
        if self.windows_mode == WindowsExecutionMode::TrustedHost {
            // A direct host process cannot honor an isolation requirement.
            // Never drop that requirement when constructing a command plan.
            if self.network != NetworkMode::Full || network != NetworkMode::Full {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "Direct Windows commands require full network access. Use MXC for isolated commands.",
                ));
            }
            validate_roots(&self.workspace, &self.kepik_home)?;
            return super::windows_exec::plan_trusted(
                &self.workspace,
                &self.kepik_home,
                self.machine.as_deref(),
                command,
            );
        }
        // The requested mode may equal or undercut the operator-configured
        // ceiling, exactly like the bubblewrap planner: escalation beyond
        // the configured mode is refused, a stricter request runs stricter.
        let mode = match (self.network, network) {
            (NetworkMode::Isolated, NetworkMode::Isolated) => NetworkMode::Isolated,
            (NetworkMode::Full, NetworkMode::Full) => NetworkMode::Full,
            (NetworkMode::Full, NetworkMode::Isolated) => NetworkMode::Isolated,
            (NetworkMode::Isolated, NetworkMode::Full) => {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "Sandbox boundary crossing: open network access is blocked in isolated Windows MXC mode. Approve running this command outside the sandbox or switch the chat to Full Access.",
                ));
            }
            _ => {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "Sandbox boundary crossing: Windows project commands require MXC execution at the configured network mode. Approve running outside the sandbox or switch the chat to Full Access.",
                ));
            }
        };
        validate_roots(&self.workspace, &self.kepik_home)?;
        super::windows_exec::plan(
            &self.workspace,
            &self.kepik_home,
            self.machine.as_deref(),
            command,
            mode,
        )
    }
    #[cfg(not(windows))]
    pub(super) fn plan_exec(&self, command: &str, network: NetworkMode) -> io::Result<SandboxPlan> {
        let home = project_home(&self.workspace)?;
        self.shell_plan(command, network, Some(path_argument(&home)?), &[])
    }

    pub fn plan_shell(&self, command: &str) -> io::Result<SandboxPlan> {
        self.plan_shell_with_network(command, self.network)
    }

    pub fn plan_shell_with_network(
        &self,
        command: &str,
        network: NetworkMode,
    ) -> io::Result<SandboxPlan> {
        // MCP and workers must retain their private, disposable profiles.
        self.shell_plan(command, network, None, &[])
    }

    /// Plan a shell with an explicit environment for the sandboxed payload.
    ///
    /// The environment is passed to the sandbox itself (`--setenv` after its
    /// `--clearenv`), because a parent-process `Command::env` is erased by the
    /// sandbox before the payload starts. Values may be credentials; callers
    /// must never log them.
    pub fn plan_shell_with_network_and_env(
        &self,
        command: &str,
        network: NetworkMode,
        env: &[(String, String)],
    ) -> io::Result<SandboxPlan> {
        self.shell_plan(command, network, None, env)
    }

    fn shell_plan(
        &self,
        command: &str,
        network: NetworkMode,
        project_home: Option<String>,
        extra_env: &[(String, String)],
    ) -> io::Result<SandboxPlan> {
        network.validate()?;
        if network == NetworkMode::Full && self.network != NetworkMode::Full {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "per-call network mode cannot escalate the configured sandbox capability",
            ));
        }
        if command.trim().is_empty() || command.contains('\0') {
            return Err(io::Error::new(ErrorKind::InvalidInput, "invalid command"));
        }
        validate_roots(&self.workspace, &self.kepik_home)?;
        let status = SandboxStatus::for_bwrap(self.bwrap.as_deref());
        if !status.available {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                status
                    .reason
                    .unwrap_or_else(|| "sandbox unavailable".into()),
            ));
        }
        {
            let workspace = path_argument(&self.workspace)?;
            let mut args: Vec<String> = [
                "--unshare-all",
                "--unshare-user",
                "--disable-userns",
                "--die-with-parent",
                "--cap-drop",
                "ALL",
                "--tmpfs",
                "/",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect();
            if network == NetworkMode::Full {
                // Only an explicitly configured Full capability may retain host net.
                args.push("--share-net".into());
            }
            for directory in RUNTIME_DIRS {
                if Path::new(directory).is_dir() {
                    args.extend(["--ro-bind".into(), (*directory).into(), (*directory).into()]);
                }
            }
            let cache = Path::new("/etc/ld.so.cache");
            if fs::symlink_metadata(cache).is_ok_and(|metadata| metadata.is_file()) {
                args.extend([
                    "--ro-bind".into(),
                    path_argument(cache)?,
                    path_argument(cache)?,
                ]);
            }
            args.extend([
                "--proc".into(),
                "/proc".into(),
                "--remount-ro".into(),
                "/proc".into(),
                "--dev".into(),
                "/dev".into(),
                "--tmpfs".into(),
                "/tmp".into(),
                "--dir".into(),
                "/tmp/home".into(),
                "--bind".into(),
                workspace.clone(),
                workspace.clone(),
            ]);
            let git = self.workspace.join(".git");
            // Never follow a workspace-controlled .git symlink to a host directory.
            if fs::symlink_metadata(&git).is_ok_and(|metadata| !metadata.file_type().is_symlink()) {
                let git = path_argument(&git)?;
                args.extend(["--ro-bind".into(), git.clone(), git]);
            }
            let project_exec = project_home.is_some();
            if let Some(home) = &project_home {
                // Initialization belongs to the sandbox, never to planning.
                args.extend(["--dir".into(), home.clone()]);
            }
            args.extend([
                "--remount-ro".into(),
                "/".into(),
                "--clearenv".into(),
                "--setenv".into(),
                "PATH".into(),
                "/usr/bin:/bin".into(),
                "--setenv".into(),
                "HOME".into(),
                project_home.unwrap_or_else(|| "/tmp/home".into()),
                "--setenv".into(),
                "TMPDIR".into(),
                "/tmp".into(),
                "--setenv".into(),
                "LANG".into(),
                "C.UTF-8".into(),
            ]);
            // Configured payload environment is part of the sandbox
            // configuration: `--clearenv` above erased any inherited values,
            // so each pair is an explicit grant. Values are never logged.
            for (key, value) in extra_env {
                args.extend(["--setenv".into(), key.clone(), value.clone()]);
            }
            args.extend([
                "--chdir".into(),
                workspace,
                "--".into(),
                "/bin/bash".into(),
                "--noprofile".into(),
                "--norc".into(),
            ]);
            // Only project exec adopts Bash's failure semantics. A mounted
            // server or worker retains its own shell contract.
            if project_exec {
                args.extend(["-e".into(), "-o".into(), "pipefail".into()]);
            }
            args.extend(["-c".into(), command.into()]);
            Ok(SandboxPlan {
                program: self.bwrap.clone().expect("availability checked"),
                args,
                cwd: self.workspace.clone(),
                kepik_home: self.kepik_home.clone(),
                network,
            })
        }
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn kepik_home(&self) -> &Path {
        &self.kepik_home
    }

    pub fn default_network(&self) -> NetworkMode {
        self.network
    }

    /// Whether `other` imposes the same MCP spawn/sandbox policy as `self`
    /// (excluding `machine`, which does not govern stdio MCP servers).
    pub fn same_mcp_policy(&self, other: &Self) -> bool {
        let same_common = self.workspace == other.workspace
            && self.kepik_home == other.kepik_home
            && self.bwrap == other.bwrap
            && self.windows_mode == other.windows_mode
            && self.network == other.network;
        #[cfg(windows)]
        {
            same_common && self.native == other.native
        }
        #[cfg(not(windows))]
        {
            same_common
        }
    }
}

/// A project's tools share their normal per-user data across commands.
/// Keep platforms separate, create nothing during planning and never let a
/// pre-existing profile link point at a different directory.
pub(super) fn project_home(root: &Path) -> io::Result<PathBuf> {
    let dir = root.join(format!(".kepik-home-{}", std::env::consts::OS));
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            #[cfg(windows)]
            let linked = {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
            };
            #[cfg(not(windows))]
            let linked = meta.is_symlink();
            if linked || !meta.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "The project tool home must be a regular directory",
                ));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(dir)
}

fn path_argument(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "sandbox paths must be valid UTF-8"))
}

fn validate_roots(workspace: &Path, kepik_home: &Path) -> io::Result<()> {
    if !workspace.is_dir() || !kepik_home.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "sandbox roots must be canonical directories",
        ));
    }
    if workspace.starts_with(kepik_home) || kepik_home.starts_with(workspace) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "workspace and daemon state must not overlap",
        ));
    }
    #[cfg(windows)]
    {
        if let Some(userprofile) = env::var_os("USERPROFILE") {
            let userprofile_path = PathBuf::from(&userprofile);
            if let Ok(home) = fs::canonicalize(&userprofile_path) {
                if home.starts_with(workspace) {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "the host home cannot be a sandbox workspace",
                    ));
                }
                let kern_dir = home.join(super::machine::LEGACY_DIR);
                if workspace.starts_with(&kern_dir) || kern_dir.starts_with(workspace) {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "workspace and user .kern state must not overlap",
                    ));
                }
            }
        }
        for var in ["SYSTEMROOT", "WINDIR"] {
            if let Some(sysroot) = env::var_os(var).and_then(|path| fs::canonicalize(path).ok()) {
                if workspace.starts_with(&sysroot) || sysroot.starts_with(workspace) {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "workspace conflicts with a reserved Windows system directory",
                    ));
                }
            }
        }
        normalize_windows_cwd(workspace)?;
    }
    #[cfg(not(windows))]
    {
        for reserved in RUNTIME_DIRS.iter().copied().chain([
            "/etc", "/proc", "/dev", "/run", "/sys", "/tmp", "/var", "/home", "/root",
        ]) {
            let reserved = Path::new(reserved);
            if reserved.starts_with(workspace)
                || (workspace.starts_with(reserved)
                    && !matches!(reserved.to_str(), Some("/tmp" | "/var" | "/home")))
            {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "workspace conflicts with a reserved sandbox mount",
                ));
            }
        }
        if let Some(home) = env::var_os("HOME").and_then(|home| fs::canonicalize(home).ok()) {
            if home.starts_with(workspace) {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "the host home cannot be a sandbox workspace",
                ));
            }
        }
        path_argument(workspace)?;
    }
    Ok(())
}

/// Normalize a Windows working directory path for `cmd.exe`.
///
/// `fs::canonicalize` on Windows returns verbatim `\\?\C:\...` paths, which
/// `cmd.exe` rejects as a current directory. This strips `\\?\` for local
/// drive paths (`\\?\C:\foo` -> `C:\foo`) and rejects unsafe verbatim/UNC
/// paths (`\\?\UNC\...` or `\\server\share`).
pub fn normalize_windows_cwd(path: &Path) -> io::Result<PathBuf> {
    let raw = path_argument(path)?;
    normalize_windows_cwd_str(&raw).map(PathBuf::from)
}

pub fn normalize_windows_cwd_str(raw: &str) -> io::Result<String> {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest
            .as_bytes()
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case(br"UNC\"))
        {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "UNC paths are not supported as a Windows exec working directory",
            ));
        }
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Ok(rest.to_owned());
        }
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "unsupported verbatim Windows path for exec working directory",
        ));
    }
    if raw.starts_with(r"\\") {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "UNC paths are not supported as a Windows exec working directory",
        ));
    }
    Ok(raw.to_owned())
}

#[cfg(not(windows))]
fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn unavailable_sandbox_fails_closed_without_host_fallback() {
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        let config = SandboxConfig::with_bwrap(
            workspace.path(),
            kepik_home.path(),
            None,
            NetworkMode::Isolated,
        )
        .unwrap();
        assert!(!config.status().available);
        assert_eq!(
            config.plan_shell("true").unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }

    #[test]
    fn network_values_are_checked_not_silently_downgraded() {
        assert_eq!(NetworkMode::parse(None).unwrap(), NetworkMode::Isolated);
        assert_eq!(
            NetworkMode::parse(Some("ALLOW")).unwrap(),
            NetworkMode::Allow
        );
        assert_eq!(NetworkMode::parse(Some("full")).unwrap(), NetworkMode::Full);
        for value in ["surprise", "", " isolated "] {
            assert_eq!(
                NetworkMode::parse(Some(value)).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
        assert_eq!(
            NetworkMode::Invalid.validate().unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }

    fn fixture_config(workspace: &Path, kepik_home: &Path, network: NetworkMode) -> SandboxConfig {
        let bwrap = kepik_home.join("bwrap-fixture");
        fs::write(&bwrap, b"fixture").unwrap();
        SandboxConfig::with_bwrap(workspace, kepik_home, Some(bwrap), network).unwrap()
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn shell_presence_cannot_enable_unconfined_exec() {
        let workspace = tempdir().unwrap();
        let home = tempdir().unwrap();
        let config = fixture_config(workspace.path(), home.path(), NetworkMode::Isolated);
        assert!(!config.status().available);
        assert_eq!(
            config.plan_shell("echo hello").unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }

    #[test]
    fn tool_home_is_project_local_and_never_redirected() {
        let root = tempdir().unwrap();
        let other = tempdir().unwrap();
        let dir = project_home(root.path()).unwrap();
        assert_eq!(dir.parent(), Some(root.path()));
        assert_ne!(dir, project_home(other.path()).unwrap());
        assert!(!dir.exists());
        fs::write(&dir, b"existing file").unwrap();
        assert_eq!(
            project_home(root.path()).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        #[cfg(unix)]
        {
            fs::remove_file(&dir).unwrap();
            std::os::unix::fs::symlink(other.path(), &dir).unwrap();
            assert_eq!(
                project_home(root.path()).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
    }

    #[test]
    fn invalid_commands_are_refused() {
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        let config = fixture_config(workspace.path(), kepik_home.path(), NetworkMode::Isolated);
        for command in ["", "   ", "echo\0x"] {
            assert_eq!(
                config.plan_shell(command).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn allow_mode_is_refused_because_it_cannot_be_enforced() {
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        assert_eq!(
            SandboxConfig::with_bwrap(
                workspace.path(),
                kepik_home.path(),
                None,
                NetworkMode::Allow
            )
            .unwrap_err()
            .kind(),
            ErrorKind::Unsupported
        );
        let config = fixture_config(workspace.path(), kepik_home.path(), NetworkMode::Isolated);
        let error = config
            .plan_shell_with_network("true", NetworkMode::Allow)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.to_string().contains("enforcement"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn full_network_requires_explicit_configuration_and_keeps_host_net() {
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        let config = fixture_config(workspace.path(), kepik_home.path(), NetworkMode::Isolated);
        let error = config
            .plan_shell_with_network("true", NetworkMode::Full)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);

        let config = fixture_config(workspace.path(), kepik_home.path(), NetworkMode::Full);
        let plan = config.plan_shell("true").unwrap();
        assert!(plan.args.contains(&"--share-net".into()));
        assert!(!plan.args.contains(&"--unshare-net".into()));
        let isolated = fixture_config(workspace.path(), kepik_home.path(), NetworkMode::Isolated);
        assert!(isolated
            .plan_shell("true")
            .unwrap()
            .args
            .contains(&"--unshare-all".into()));
    }

    #[test]
    fn overlapping_or_reserved_roots_are_refused() {
        let kepik_home = tempdir().unwrap();
        let nested = kepik_home.path().join("workspace");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            SandboxConfig::with_bwrap(&nested, kepik_home.path(), None, NetworkMode::Isolated)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        // A missing Unix path on Windows exercises canonicalization, not
        // the reserved-root policy. Use the actual protected directories
        // of the current platform, including a Windows system descendant.
        #[cfg(not(windows))]
        let roots = ["/etc", "/usr", "/proc", "/run"].map(PathBuf::from);
        #[cfg(windows)]
        let roots = {
            let system = PathBuf::from(env::var_os("SystemRoot").unwrap());
            [system.join("System32"), system]
        };
        for reserved in &roots {
            assert_eq!(
                SandboxConfig::with_bwrap(reserved, kepik_home.path(), None, NetworkMode::Isolated)
                    .unwrap_err()
                    .kind(),
                ErrorKind::PermissionDenied,
                "workspace {} must be refused",
                reserved.display()
            );
        }
    }

    #[test]
    fn machine_access_never_replaces_the_project_or_relaxes_state_checks() {
        let state = tempdir().unwrap();
        let project = tempdir().unwrap();
        let root = project.path().ancestors().last().unwrap();
        for bad in [state.path(), state.path().parent().unwrap(), root] {
            assert_eq!(
                SandboxConfig::detect_machine(bad, state.path(), NetworkMode::Isolated)
                    .unwrap_err()
                    .kind(),
                ErrorKind::PermissionDenied
            );
        }
        let config =
            SandboxConfig::detect_machine(project.path(), state.path(), NetworkMode::Isolated);
        #[cfg(windows)]
        {
            let config = config.unwrap();
            assert_eq!(config.workspace(), project.path().canonicalize().unwrap());
            let access = config.machine.unwrap();
            assert!(access
                .roots
                .iter()
                .all(|p| p.is_absolute() && p.parent().is_none()));
            assert!(!access.allows(&state.path().canonicalize().unwrap()));
        }
        #[cfg(not(windows))]
        assert_eq!(config.unwrap_err().kind(), ErrorKind::Unsupported);
    }

    #[test]
    fn host_home_cannot_be_a_workspace() {
        let Some(home) = env::var_os("HOME") else {
            return;
        };
        let home = match fs::canonicalize(&home) {
            Ok(home) => home,
            Err(_) => return,
        };
        if !home.is_dir() || home == Path::new("/") {
            return;
        }
        let kepik_home = tempdir().unwrap();
        assert_eq!(
            SandboxConfig::with_bwrap(&home, kepik_home.path(), None, NetworkMode::Isolated)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn plan_mounts_only_workspace_writable_with_private_tmp() {
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        let config = fixture_config(workspace.path(), kepik_home.path(), NetworkMode::Isolated);
        let plan = config.plan_shell("printf ok").unwrap();
        assert_eq!(plan.cwd, workspace.path());
        // No host bind of /, /tmp, /etc (beyond ld.so.cache), /home, /run, or
        // daemon state; the only writable host mount is the workspace itself.
        let bind_sources: Vec<&str> = plan
            .args
            .iter()
            .zip(plan.args.iter().skip(1))
            .filter(|(flag, _)| flag.as_str() == "--ro-bind" || flag.as_str() == "--bind")
            .map(|(_, source)| source.as_str())
            .collect();
        assert!(bind_sources.contains(&"/usr"));
        assert!(!bind_sources.contains(&"/"));
        assert!(!bind_sources.contains(&"/tmp"));
        assert!(!bind_sources.contains(&"/etc"));
        assert!(!bind_sources.contains(&"/home"));
        assert!(!bind_sources.contains(&"/run"));
        assert!(!bind_sources.contains(&"/var"));
        let kern_home_arg = kepik_home.path().to_string_lossy().into_owned();
        assert!(
            !bind_sources.contains(&kern_home_arg.as_str()),
            "daemon state must not be mounted"
        );
        // Private tmpfs /tmp, never a host bind.
        let tmp_index = plan.args.iter().position(|arg| arg == "/tmp").unwrap();
        assert_eq!(plan.args[tmp_index - 1], "--tmpfs");
        // Bash runs with a cleared environment and no rc/profile files.
        let bash_index = plan.args.iter().position(|arg| arg == "/bin/bash").unwrap();
        assert_eq!(
            &plan.args[bash_index + 1..bash_index + 3],
            &["--noprofile".to_string(), "--norc".to_string()]
        );
        assert!(plan.args.contains(&"--clearenv".into()));
        assert!(plan.args.contains(&"--die-with-parent".into()));
        assert!(plan.args.contains(&"--disable-userns".into()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn git_directory_is_mounted_read_only_not_followed_through_symlinks() {
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join(".git")).unwrap();
        let config = fixture_config(workspace.path(), kepik_home.path(), NetworkMode::Isolated);
        let plan = config.plan_shell("true").unwrap();
        let git = workspace.path().join(".git").to_string_lossy().into_owned();
        let git_index = plan.args.iter().position(|arg| arg == &git).unwrap();
        assert_eq!(plan.args[git_index - 1], "--ro-bind");

        let linked = tempdir().unwrap();
        #[cfg(unix)]
        {
            fs::remove_dir_all(workspace.path().join(".git")).unwrap();
            std::os::unix::fs::symlink(linked.path(), workspace.path().join(".git")).unwrap();
        }
        let plan = config.plan_shell("true").unwrap();
        assert!(
            !plan.args.contains(&git),
            "a symlinked .git must not be bind-mounted"
        );
    }

    #[cfg(unix)]
    #[test]
    fn real_bwrap_profile_is_qualified_when_available() {
        let Some(bwrap) = find_on_path("bwrap") else {
            eprintln!("skipped: bubblewrap is not available on PATH");
            return;
        };
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let kepik_home = root.path().join("kern-home");
        fs::create_dir_all(workspace.join(".git")).unwrap();
        fs::write(workspace.join(".git/config"), "gitconfig").unwrap();
        fs::write(workspace.join("file.txt"), "file\n").unwrap();
        fs::create_dir_all(&kepik_home).unwrap();
        fs::write(kepik_home.join("secret.txt"), "secret").unwrap();
        let host_secret = tempdir().unwrap();
        fs::write(host_secret.path().join("marker"), "host").unwrap();
        let config =
            SandboxConfig::with_bwrap(&workspace, &kepik_home, Some(bwrap), NetworkMode::Isolated)
                .unwrap();
        let plan = config
            .plan_shell(
                r#"cat file.txt
printf workspace-write > out.txt
printf tmp-write > /tmp/out.txt
if echo x >> .git/config 2>/dev/null; then exit 21; fi
if test -e /etc/passwd || test -e /etc/shadow || test -e /etc/hostname; then exit 22; fi
if test -e "$KEPIK_HOME" || test -e /home || test -e /root; then exit 23; fi
if test -e /run || test -e /var; then exit 24; fi
if test -e /proc/meminfo && test -w /proc/self/oom_score_adj 2>/dev/null; then exit 25; fi
env"#,
            )
            .unwrap();
        let output = std::process::Command::new(&plan.program)
            .args(&plan.args)
            .env_clear()
            .env("KEPIK_HOME", &kepik_home)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "real bwrap profile failed: {} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.starts_with("file\n"),
            "workspace read failed: {stdout}"
        );
        for forbidden in [
            "KEPIK_HOME",
            kepik_home.to_string_lossy().as_ref(),
            host_secret.path().to_string_lossy().as_ref(),
        ] {
            assert!(!stdout.contains(forbidden), "child env leaked {forbidden}");
        }
        assert_eq!(
            fs::read_to_string(workspace.join("out.txt")).unwrap(),
            "workspace-write"
        );
        assert_eq!(
            fs::read_to_string(workspace.join(".git/config")).unwrap(),
            "gitconfig"
        );
    }

    #[test]
    fn windows_cwd_normalizer_strips_verbatim_drive_and_rejects_unc() {
        assert_eq!(
            normalize_windows_cwd_str(r"\\?\C:\Users\Dysis\proj").unwrap(),
            r"C:\Users\Dysis\proj"
        );
        assert_eq!(
            normalize_windows_cwd_str(r"\\?\d:\work\repo").unwrap(),
            r"d:\work\repo"
        );
        assert_eq!(
            normalize_windows_cwd_str(r"C:\Users\Dysis\proj").unwrap(),
            r"C:\Users\Dysis\proj"
        );
        assert_eq!(
            normalize_windows_cwd_str(r"\\?\UNC\server\share\proj")
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            normalize_windows_cwd_str(r"\\?\unc\server\share\proj")
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            normalize_windows_cwd_str(r"\\server\share\proj")
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            normalize_windows_cwd_str(r"\\?\Volume{01234567}\proj")
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }

    #[test]
    fn windows_execution_mode_defaults_to_isolated_mxc_and_supports_trusted_host() {
        let workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        let config = SandboxConfig::with_bwrap(
            workspace.path(),
            kepik_home.path(),
            None,
            NetworkMode::Isolated,
        )
        .unwrap();
        assert_eq!(
            config.windows_execution_mode(),
            WindowsExecutionMode::IsolatedMxc
        );
        let trusted = config.with_trusted_host();
        assert_eq!(
            trusted.windows_execution_mode(),
            WindowsExecutionMode::TrustedHost
        );
    }

    #[cfg(windows)]
    #[test]
    fn trusted_host_requires_full_network_at_configuration_and_call_time() {
        let project = tempdir().unwrap();
        let state = tempdir().unwrap();
        for (configured, requested) in [
            (NetworkMode::Isolated, NetworkMode::Isolated),
            (NetworkMode::Isolated, NetworkMode::Full),
            (NetworkMode::Full, NetworkMode::Isolated),
            (NetworkMode::Full, NetworkMode::Allow),
            (NetworkMode::Full, NetworkMode::Invalid),
        ] {
            let config = SandboxConfig::detect(project.path(), state.path(), configured)
                .unwrap()
                .with_trusted_host();
            if configured == NetworkMode::Isolated {
                assert!(!config.status().available);
            }
            let err = config.plan_exec("Get-Date", requested).err().unwrap();
            assert_eq!(err.kind(), ErrorKind::PermissionDenied);
            assert!(err.to_string().contains("full network access"));
        }
    }

    #[test]
    fn same_mcp_policy_compares_mcp_relevant_fields() {
        let workspace = tempdir().unwrap();
        let other_workspace = tempdir().unwrap();
        let kepik_home = tempdir().unwrap();
        let base = SandboxConfig::with_bwrap(
            workspace.path(),
            kepik_home.path(),
            None,
            NetworkMode::Isolated,
        )
        .unwrap();
        let identical = SandboxConfig::with_bwrap(
            workspace.path(),
            kepik_home.path(),
            None,
            NetworkMode::Isolated,
        )
        .unwrap();
        assert!(base.same_mcp_policy(&identical));

        let different_network =
            SandboxConfig::with_bwrap(workspace.path(), kepik_home.path(), None, NetworkMode::Full)
                .unwrap();
        assert!(!base.same_mcp_policy(&different_network));

        let different_workspace = SandboxConfig::with_bwrap(
            other_workspace.path(),
            kepik_home.path(),
            None,
            NetworkMode::Isolated,
        )
        .unwrap();
        assert!(!base.same_mcp_policy(&different_workspace));

        let different_mode = base.clone().with_trusted_host();
        assert!(!base.same_mcp_policy(&different_mode));
    }
}

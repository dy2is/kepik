//! Fail-closed process sandbox planning. Planning never enables daemon effects.
//!
//! Only the declared workspace is a writable host mount. Runtime files are
//! read-only; proc/dev/tmp are private. Host-filtered networking is unsupported
//! until an enforcement backend exists: `Allow` is NOT an alias for `Full`.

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
    network: NetworkMode,
}

// No host /etc tree, user homes, /run, /var, or host temporary directory.
#[cfg(not(windows))]
const RUNTIME_DIRS: &[&str] = &["/usr", "/bin", "/sbin", "/lib", "/lib64"];

impl SandboxConfig {
    pub fn detect(
        workspace: impl AsRef<Path>,
        kepik_home: impl AsRef<Path>,
        network: NetworkMode,
    ) -> io::Result<Self> {
        #[cfg(windows)]
        {
            Self::with_bwrap(workspace, kepik_home, find_windows_cmd(), network)
        }
        #[cfg(not(windows))]
        {
            Self::with_bwrap(workspace, kepik_home, find_on_path("bwrap"), network)
        }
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
            network,
        })
    }

    /// Binary presence only, not a successful namespace/platform qualification.
    /// Execution must treat every bubblewrap setup failure as a failure, never
    /// retry the command on the host.
    pub fn status(&self) -> SandboxStatus {
        #[cfg(windows)]
        {
            match &self.bwrap {
                Some(path) if path.is_file() => SandboxStatus {
                    available: true,
                    kind: "windows_job_object".into(),
                    reason: None,
                },
                Some(_) => SandboxStatus {
                    available: false,
                    kind: "windows_job_object".into(),
                    reason: Some("configured Windows shell executable is not a file".into()),
                },
                None => SandboxStatus {
                    available: false,
                    kind: "windows_job_object".into(),
                    reason: Some("cmd.exe is not available".into()),
                },
            }
        }
        #[cfg(not(windows))]
        {
            match &self.bwrap {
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

    pub fn plan_shell(&self, command: &str) -> io::Result<SandboxPlan> {
        self.plan_shell_with_network(command, self.network)
    }

    pub fn plan_shell_with_network(
        &self,
        command: &str,
        network: NetworkMode,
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
        let status = self.status();
        if !status.available {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                status
                    .reason
                    .unwrap_or_else(|| "sandbox unavailable".into()),
            ));
        }
        #[cfg(windows)]
        {
            let cwd = normalize_windows_cwd(&self.workspace)?;
            let args = vec!["/D".into(), "/S".into(), "/C".into(), command.into()];
            Ok(SandboxPlan {
                program: self.bwrap.clone().expect("availability checked"),
                args,
                cwd,
                kepik_home: self.kepik_home.clone(),
                network,
            })
        }
        #[cfg(not(windows))]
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
            args.extend([
                "--remount-ro".into(),
                "/".into(),
                "--clearenv".into(),
                "--setenv".into(),
                "PATH".into(),
                "/usr/bin:/bin".into(),
                "--setenv".into(),
                "HOME".into(),
                "/tmp/home".into(),
                "--setenv".into(),
                "TMPDIR".into(),
                "/tmp".into(),
                "--setenv".into(),
                "LANG".into(),
                "C.UTF-8".into(),
                "--chdir".into(),
                workspace,
                "--".into(),
                "/bin/bash".into(),
                "--noprofile".into(),
                "--norc".into(),
                "-c".into(),
                command.into(),
            ]);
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
            }
            if let Ok(kern_dir) = fs::canonicalize(userprofile_path.join(".kern")) {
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
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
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

#[cfg(windows)]
fn find_windows_cmd() -> Option<PathBuf> {
    if let Some(comspec) = env::var_os("COMSPEC") {
        let candidate = PathBuf::from(comspec);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(on_path) = find_on_path("cmd.exe") {
        return Some(on_path);
    }
    env::var_os("SYSTEMROOT")
        .map(|root| PathBuf::from(root).join("System32").join("cmd.exe"))
        .filter(|candidate| candidate.is_file())
}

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
        for reserved in ["/etc", "/usr", "/proc", "/run"] {
            assert_eq!(
                SandboxConfig::with_bwrap(reserved, kepik_home.path(), None, NetworkMode::Isolated)
                    .unwrap_err()
                    .kind(),
                ErrorKind::PermissionDenied,
                "workspace {reserved} must be refused"
            );
        }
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
}

//! Windows command execution authority.
//!
//! Supports two explicit modes:
//! - `IsolatedMxc`: runs inside Microsoft's MXC `ProcessContainer` sandbox
//!   (default / Auto mode). Never silently falls back to a host shell.
//! - `TrustedHost`: runs PowerShell directly on the host with a Win32 Job
//!   Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `TerminateJobObject`) for
//!   process-tree cleanup (Full Access mode or user-approved boundary crossing).
use super::registry::{validate_exec_length, WINDOWS_EXEC_SOURCE as EXEC_SOURCE};
use super::sandbox::{normalize_windows_cwd, NetworkMode, SandboxStatus};
use mxc_sdk::v1::{
    self, ContainerRequest, Containment, FilesystemPolicy, MxcProcess, NetworkAction,
    NetworkEgressPolicy, NetworkIngressPolicy, NetworkPolicy, UiPolicy,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
    process::ExitStatusExt,
};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use tokio::io::AsyncRead;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    },
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        SystemInformation::GetSystemWindowsDirectoryW,
        Threading::{
            GetExitCodeProcess, OpenProcess, CREATE_NO_WINDOW, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

fn denied(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, reason)
}
fn system_dir() -> io::Result<PathBuf> {
    let mut buffer = [0u16; 32768];
    // SAFETY: the length is in UTF-16 code units, including space for NUL.
    let n =
        unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if n == 0 || n >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(
        String::from_utf16(&buffer[..n]).map_err(io::Error::other)?,
    ))
}

/// MXC network policy for a configured mode. `Full` is the operator's
/// explicit daemon-startup choice (`KEPIK_EXEC_NET=full`): host networking
/// inside the same filesystem-confined container. Anything else fails
/// closed to the denied policy at the planner boundary.
fn network_policy(mode: NetworkMode) -> NetworkPolicy {
    let action = match mode {
        NetworkMode::Full => NetworkAction::Allow,
        _ => NetworkAction::Deny,
    };
    NetworkPolicy {
        egress: Some(NetworkEgressPolicy {
            default: Some(action),
            ..Default::default()
        }),
        ingress: Some(NetworkIngressPolicy {
            default: Some(action),
            host_loopback: Some(action),
        }),
        ..Default::default()
    }
}

fn base_request(command: String, network: NetworkMode) -> ContainerRequest {
    ContainerRequest {
        containment: Containment::ProcessContainer(Default::default()),
        network: Some(network_policy(network)),
        // Console PowerShell needs Win32k at startup. Keep MXC's container
        // desktop, no host clipboard, input injection or desktop control.
        ui: Some(UiPolicy {
            disable: false,
            ..Default::default()
        }),
        inherit_default_environment: Some(false),
        ..ContainerRequest::new(command)
    }
}
const SHELL: &str = r"System32\WindowsPowerShell\v1.0\powershell.exe";
pub(super) fn status() -> SandboxStatus {
    status_for(NetworkMode::Isolated)
}

/// Probe result for the mode actually configured: the Full policy is
/// qualified on its own request, not inferred from the isolated probe.
pub(super) fn status_for(mode: NetworkMode) -> SandboxStatus {
    static ISOLATED: OnceLock<SandboxStatus> = OnceLock::new();
    static FULL: OnceLock<SandboxStatus> = OnceLock::new();
    let cell = if mode == NetworkMode::Full {
        &FULL
    } else {
        &ISOLATED
    };
    cell.get_or_init(|| {
        let request = base_request("cmd.exe /d /c exit 0".into(), mode);
        let available = system_dir().is_ok_and(|dir| dir.join(SHELL).is_file())
            && v1::probe(Some(&request)).is_ok_and(|p| {
                p.tier == Some("base-container")
                    && p.needs_dacl_augmentation == Some(false)
                    && p.error.is_none()
                    && p.probes.base_container_supports_deny_paths
            });
        SandboxStatus {
            available,
            kind: "windows_mxc".into(),
            reason: (!available).then(|| {
                "Windows project commands require MXC path restrictions and Windows PowerShell. No unrestricted shell will be used.".into()
            }),
        }
    }).clone()
}

fn find_trusted_powershell() -> io::Result<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("pwsh.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Ok(os) = system_dir() {
        if let Some(drive) = os.ancestors().last() {
            let pwsh7 = drive.join(r"Program Files\PowerShell\7\pwsh.exe");
            if pwsh7.is_file() {
                return Ok(pwsh7);
            }
        }
        let winps = os.join(SHELL);
        if winps.is_file() {
            return Ok(winps);
        }
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        "No PowerShell executable (pwsh.exe or powershell.exe) was found on this Windows host.",
    ))
}

/// Availability probe for direct `TrustedHost` PowerShell execution.
pub(super) fn trusted_status() -> SandboxStatus {
    match find_trusted_powershell() {
        Ok(_) => SandboxStatus {
            available: true,
            kind: "windows_trusted_host".into(),
            reason: None,
        },
        Err(err) => SandboxStatus {
            available: false,
            kind: "windows_trusted_host".into(),
            reason: Some(err.to_string()),
        },
    }
}

enum PlanKind {
    IsolatedMxc {
        request: Box<ContainerRequest>,
        profile: Arc<tempfile::TempDir>,
    },
    TrustedHost {
        shell: PathBuf,
        cwd: PathBuf,
        command: String,
    },
}

pub(super) struct Plan {
    machine: Option<super::machine::MachineAccess>,
    // Prevent renames while resolving the permitted root and running the process.
    root: File,
    kind: PlanKind,
}

impl Plan {
    /// Return the machine-scoped output resolver for both `IsolatedMxc` (bound
    /// to the exact MXC `FilesystemPolicy`) and `TrustedHost` (bound to the
    /// `MachineAccess` grant directly). A file-only grant cannot reach here.
    pub(super) fn output_scope(&self) -> Option<OutputScope<'_>> {
        let grant = self.machine.as_ref()?;
        match &self.kind {
            PlanKind::IsolatedMxc { request, .. } => Some(OutputScope {
                grant,
                policy: Some(request.filesystem.as_ref()?),
            }),
            PlanKind::TrustedHost { .. } => Some(OutputScope {
                grant,
                policy: None,
            }),
        }
    }
}

pub(super) struct OutputScope<'a> {
    pub(super) grant: &'a super::machine::MachineAccess,
    pub(super) policy: Option<&'a FilesystemPolicy>,
}

impl OutputScope<'_> {
    pub(super) fn resolve(
        &self,
        project: &super::capability::PathCapability,
        input: &str,
    ) -> io::Result<(PathBuf, String)> {
        use super::fs::windows_containment::is_contained_in_windows_root as contains;
        // Only a fully qualified caller path can select another volume.
        let absolute = if Path::new(input).is_absolute() {
            input.to_owned()
        } else {
            path(&project.root.join(project.evidence_relative(input)?))?
        };
        let (volume, relative) = self.grant.target(&absolute)?;
        let target = path(&volume.join(&relative))?;
        if relative == "." {
            return Err(denied(
                "Declared output is outside the command's writable folders",
            ));
        }
        if let Some(policy) = self.policy {
            let includes = |roots: &[String]| roots.iter().any(|root| contains(root, &target));
            if !includes(&policy.readwrite_paths)
                || includes(&policy.denied_paths)
                || policy
                    .readonly_paths
                    .iter()
                    .any(|root| Path::new(root).parent().is_some() && contains(root, &target))
            {
                return Err(denied(
                    "Declared output is outside the command's writable folders",
                ));
            }
        }
        if contains(&path(&project.root)?, &target) {
            return Ok((project.root.clone(), project.evidence_relative(&target)?));
        }
        Ok((volume.to_owned(), relative))
    }
}

fn path(p: &Path) -> io::Result<String> {
    normalize_windows_cwd(p)?
        .into_os_string()
        .into_string()
        .map_err(|_| denied("Invalid Windows path"))
}

fn pin(root: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root)?;
    let meta = file.metadata()?;
    if !meta.is_dir()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || fs::canonicalize(root)? != root
    {
        return Err(denied("Project root changed before command launch"));
    }
    Ok(file)
}

// Builds and editors delete entries during the walk. Never skip the root.
fn present<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        found => found.map(Some),
    }
}

// Windows may refuse an open while a delete is pending. Recheck the
// entry, never treat access denied itself as evidence that it vanished.
fn open_entry<T>(mut open: impl FnMut() -> io::Result<T>) -> io::Result<Option<T>> {
    let mut result = open();
    for delay in [1, 4] {
        if !matches!(&result, Err(error) if error.raw_os_error() == Some(5)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(delay));
        result = open();
    }
    present(result)
}

#[derive(Clone, Copy)]
enum LinkScope {
    Project,
    Protected,
}

// A hard link is also a valid path *inside* the project. Reject existing
// aliases rather than trusting path-based isolation to infer their origins.
fn check_links(root: &Path, scope: LinkScope) -> io::Result<()> {
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        let entries = if dir == root {
            fs::read_dir(&dir)?
        } else if let Some(entries) = open_entry(|| fs::read_dir(&dir))? {
            entries
        } else {
            continue;
        };
        for entry in entries {
            let Some(item) = present(entry)? else {
                continue;
            };
            let Some(meta) = present(item.metadata())? else {
                continue;
            };
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                // MXC resolves targets independently. Never traverse them here.
                continue;
            }
            if meta.is_dir() {
                dirs.push(item.path());
                continue;
            }
            let Some(handle) = open_entry(|| {
                OpenOptions::new()
                    .access_mode(0)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(item.path())
            })?
            else {
                continue;
            };
            // A deletion after open can leave this handle with zero names.
            // Only multiple names create an alias during this tree scan.
            if handle_information(&handle)?.nNumberOfLinks > 1 {
                if matches!(scope, LinkScope::Protected) {
                    return Err(denied(
                        "A protected file is hard-linked. The sandbox cannot run this command.",
                    ));
                }
                let path = item.path();
                let name = super::redact::redact_text(
                    &path.strip_prefix(root).unwrap_or(&path).to_string_lossy(),
                );
                return Err(denied(&format!(
                    "The project file {name} is hard-linked. The sandbox requires a separate copy before running commands."
                )));
            }
        }
    }
    Ok(())
}

fn handle_information(handle: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file outlives the call and info is writable.
    if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Identify the opened file, including its volume. A zero index does not
/// qualify a volume for incremental parsing of a changed journal.
pub(crate) fn windows_file_identity(handle: &File) -> Option<(u32, u64)> {
    let info = handle_information(handle).ok()?;
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    (index != 0).then_some((info.dwVolumeSerialNumber, index))
}

pub(crate) fn check_single_link(handle: &File) -> io::Result<()> {
    if handle_information(handle)?.nNumberOfLinks != 1 {
        return Err(denied(
            "A protected or project file is hard-linked. Use a separate copy before running commands.",
        ));
    }
    Ok(())
}

// Quote a single Windows argv entry, including backslashes before quotes.
fn quote(s: &str) -> String {
    let mut arg = String::from("\"");
    let mut count = 0;
    for c in s.chars() {
        if c == '\\' {
            count += 1;
            continue;
        }
        let escapes = if c == '"' { count * 2 + 1 } else { count };
        arg.extend(std::iter::repeat_n('\\', escapes));
        arg.push(c);
        count = 0;
    }
    arg.extend(std::iter::repeat_n('\\', count * 2));
    arg.push('"');
    arg
}

// Both launchers use the same statement and exit-status handling. Profile
// setup is selected by a fixed prefix, never by inherited environment data.
// The shell removes the separate source variable before invoking any child.
const EXECUTABLE_EXTENSIONS: &str = ".COM;.EXE;.BAT;.CMD";

// PowerShell uses PATHEXT to decide whether to wait for a native process
// and collect its exit code. Supply the fallback before starting the shell.
// Preserve any nonempty host configuration, including custom extensions.
fn host_path_ext(value: Option<std::ffi::OsString>) -> std::ffi::OsString {
    value
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| EXECUTABLE_EXTENSIONS.into())
}

/// The runner travels on the command line, which Windows limits to 32,767
/// UTF-16 units. Send neither its comments nor its indentation. It contains
/// no here-string, so whole-line trimming cannot change its meaning.
fn powershell_runner(isolated: bool) -> String {
    let mut out = format!("$private:KepikIsolated = ${isolated}\n");
    for line in include_str!("windows_exec/runner.ps1").lines() {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}
static POWERSHELL_RUNNER: LazyLock<String> = LazyLock::new(|| powershell_runner(true));
static TRUSTED_POWERSHELL_WRAPPER: LazyLock<String> = LazyLock::new(|| powershell_runner(false));

fn trusted_powershell_args() -> [&'static str; 5] {
    [
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        TRUSTED_POWERSHELL_WRAPPER.as_str(),
    ]
}

/// Only accept versioned editor installations explicitly on the user's PATH.
/// Never export PATH itself, the Hub, a parent folder or a profile directory.
fn editor_executable(dir: &Path, programs: &Path, local: Option<&Path>) -> Option<PathBuf> {
    if !dir.is_absolute() || dir.to_str()?.contains(';') {
        return None;
    }
    let parent = dir.parent()?;
    let (version, exe) = if parent == programs.join("Blender Foundation")
        || local.is_some_and(|base| parent == base.join("Programs").join("Blender Foundation"))
    {
        (
            dir.file_name()?.to_str()?.strip_prefix("Blender ")?,
            "blender.exe",
        )
    } else if dir.file_name()? == "Editor"
        && (parent.parent()? == programs.join("Unity").join("Hub").join("Editor")
            || local.is_some_and(|base| parent.parent() == Some(base.join("Unity").as_path())))
    {
        (parent.file_name()?.to_str()?, "Unity.exe")
    } else {
        return None;
    };
    (version.as_bytes().first()?.is_ascii_digit()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.'))
    .then(|| dir.join(exe))
}

#[test]
fn editor_paths_only_admit_versioned_installations() {
    let programs = Path::new(r"C:\Program Files");
    let local = Path::new(r"C:\Users\demo\AppData\Local");
    let resolve = |s: &str| editor_executable(Path::new(s), programs, Some(local));
    for (dir, exe) in [
        (
            r"C:\Program Files\Blender Foundation\Blender 5.2",
            "blender.exe",
        ),
        (
            r"C:\Users\demo\AppData\Local\Programs\Blender Foundation\Blender 5.2",
            "blender.exe",
        ),
        (
            r"C:\Program Files\Unity\Hub\Editor\2022.3.22f1\Editor",
            "Unity.exe",
        ),
        (
            r"C:\Users\demo\AppData\Local\Unity\2022.3.22f1\Editor",
            "Unity.exe",
        ),
    ] {
        assert_eq!(resolve(dir), Some(Path::new(dir).join(exe)));
    }
    for dir in [
        r"C:\Users\demo\AppData\Local\Unity",
        r"C:\Users\demo\AppData\Local\Unity\cache\Editor",
        r"C:\Users\demo\AppData\Local\Programs\Blender Foundation\Blender 5;bad",
        r"C:\workspace\Blender Foundation\Blender 5.2",
        r"C:\Program Files\Unity\Hub\Editor\2022.3.22f1",
        r"C:\Program Files\Unity\Hub\Editor\2022.3.22f1\Editor\Data",
        r"Unity\2022.3.22f1\Editor",
    ] {
        assert_eq!(resolve(dir), None, "{dir}");
    }
}

#[test]
fn trusted_host_output_scope_resolves_external_cited_paths_and_refuses_protected_roots() {
    use super::capability::{Access, PathCapability};
    use super::machine::MachineAccess;

    let temp = tempfile::tempdir().unwrap();
    let base = normalize_windows_cwd(&temp.path().canonicalize().unwrap()).unwrap();
    let project = base.join("project");
    let state = base.join("private");
    let external = base.join("diagnostics");
    for folder in [&project, &state, &external] {
        fs::create_dir(folder).unwrap();
    }
    let grant = MachineAccess::new(&state).unwrap();
    let project_cap = PathCapability::workspace(&project, Access::Read).unwrap();
    let outside_file = external.join("out.log");
    let outside_str = outside_file.to_str().unwrap();

    // The launcher pins the canonical capability and converts only the
    // shell's cwd to Win32 form. A changed root must still fail closed.
    assert!(pin(&project_cap.root.join("not-present")).is_err());
    let trusted_plan = Plan {
        machine: Some(grant),
        root: pin(&project_cap.root).unwrap(),
        kind: PlanKind::TrustedHost {
            shell: PathBuf::from("pwsh.exe"),
            cwd: project.clone(),
            command: "echo ok".into(),
        },
    };
    let scope = trusted_plan
        .output_scope()
        .expect("TrustedHost with MachineAccess must provide OutputScope");
    let (resolved_root, resolved_rel) = scope
        .resolve(&project_cap, outside_str)
        .expect("TrustedHost must resolve external cited_path cleanly");
    assert_eq!(resolved_root.join(&resolved_rel), outside_file);

    for forbidden in [
        state.join("secret"),
        external.join("alias~1/out"),
        PathBuf::from("../diagnostics/out.log"),
        PathBuf::from(".kepik/private"),
    ] {
        assert!(
            scope
                .resolve(&project_cap, forbidden.to_str().unwrap())
                .is_err(),
            "expected protected/invalid path to be refused: {forbidden:?}"
        );
    }

    let project_only_plan = Plan {
        machine: None,
        root: pin(&project_cap.root).unwrap(),
        kind: PlanKind::TrustedHost {
            shell: PathBuf::from("pwsh.exe"),
            cwd: project,
            command: "echo ok".into(),
        },
    };
    assert!(project_only_plan.output_scope().is_none());
}

#[test]
fn plan_trusted_enforces_exec_source_utf16_limit() {
    let temp = tempfile::tempdir().unwrap();
    let max_command_units = 32767 - EXEC_SOURCE.len() - 1;
    let oversized = "a".repeat(max_command_units);
    let err = plan_trusted(temp.path(), temp.path(), None, &oversized)
        .err()
        .expect("oversized command must be rejected");
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
    assert!(err.to_string().contains("too long"), "{err}");
}

#[cfg(test)]
#[test]
fn network_policy_matches_the_configured_mode() {
    let isolated = network_policy(NetworkMode::Isolated);
    assert_eq!(isolated.egress.unwrap().default, Some(NetworkAction::Deny));
    assert_eq!(
        isolated.ingress.clone().unwrap().default,
        Some(NetworkAction::Deny)
    );
    assert_eq!(
        isolated.ingress.unwrap().host_loopback,
        Some(NetworkAction::Deny)
    );

    let full = network_policy(NetworkMode::Full);
    assert_eq!(full.egress.unwrap().default, Some(NetworkAction::Allow));
    assert_eq!(
        full.ingress.clone().unwrap().default,
        Some(NetworkAction::Allow)
    );
    assert_eq!(
        full.ingress.unwrap().host_loopback,
        Some(NetworkAction::Allow)
    );

    // Any unrecognized mode fails closed to denied.
    let invalid = network_policy(NetworkMode::Invalid);
    assert_eq!(invalid.egress.unwrap().default, Some(NetworkAction::Deny));
}

#[cfg(test)]
fn trusted_test_shells() -> Vec<PathBuf> {
    let mut shells = vec![find_trusted_powershell().expect("PowerShell required for host tests")];
    let windows_ps = system_dir().unwrap().join(SHELL);
    if windows_ps.is_file() && !shells.contains(&windows_ps) {
        shells.push(windows_ps);
    }
    shells
}

#[cfg(test)]
fn run_trusted_fixture(shell: &Path, source: &str) -> std::process::Output {
    run_trusted_fixture_with_wsl_utf8(shell, source, None)
}

#[cfg(test)]
fn run_trusted_fixture_with_wsl_utf8(
    shell: &Path,
    source: &str,
    wsl_utf8: Option<&str>,
) -> std::process::Output {
    use std::os::windows::process::CommandExt;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("host-home");
    let mut command = std::process::Command::new(shell);
    if let Some(value) = wsl_utf8 {
        command.env("WSL_UTF8", value);
    } else {
        command.env_remove("WSL_UTF8");
    }
    let output = command
        .args(trusted_powershell_args())
        .current_dir(dir.path())
        .env(EXEC_SOURCE, source)
        .env("HOME", &home)
        .env("APPDATA", dir.path().join("host-roaming"))
        .env("LOCALAPPDATA", dir.path().join("host-local"))
        .env("ProgramData", dir.path().join("host-data"))
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap();
    assert!(!home.exists(), "host command initialized an MXC profile");
    output
}

#[test]
fn trusted_powershell_missing_path_ext_preserves_native_exit_and_output() {
    use std::os::windows::process::CommandExt;
    assert_eq!(host_path_ext(Some(".EXE;.CUSTOM".into())), ".EXE;.CUSTOM");
    for shell in trusted_test_shells() {
        for value in [None, Some(std::ffi::OsString::new())] {
            let result = std::process::Command::new(&shell)
                .args(trusted_powershell_args())
                .env("PATHEXT", host_path_ext(value))
                .env(
                    EXEC_SOURCE,
                    r#"cmd.exe /d /c exit 31; "observed=$LASTEXITCODE""#,
                )
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(31), "{shell:?} {result:?}");
            assert_eq!(
                String::from_utf8_lossy(&result.stdout).trim(),
                "observed=31"
            );
        }
    }
}

#[test]
fn trusted_powershell_defaults_wsl_to_utf8_and_preserves_explicit_settings() {
    for shell in trusted_test_shells() {
        for (setting, expected) in [(None, "1"), (Some("0"), "0")] {
            let result =
                run_trusted_fixture_with_wsl_utf8(&shell, "cmd.exe /d /c echo %WSL_UTF8%", setting);
            assert!(result.status.success(), "{shell:?} {result:?}");
            assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), expected);
        }
    }
}

#[test]
fn trusted_powershell_drains_tar_listings_and_preserves_late_failures() {
    if !system_dir().unwrap().join(r"System32\tar.exe").is_file() {
        eprintln!("skipped: the Windows tar executable is unavailable");
        return;
    }
    // More than a pipe buffer of names forces the reader to keep draining.
    // The missing pattern is only diagnosed after all matches are printed.
    const ARCHIVE: &str = r#"
        $env:PATH = "$env:SystemRoot\System32"
        Add-Type -AssemblyName System.IO.Compression
        $stream = [IO.File]::OpenWrite([IO.Path]::Combine($PWD.Path, "tiny.zip"))
        $archive = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Create)
        try {
            for ($i=1; $i -le 5000; $i++) { [void]$archive.CreateEntry("entry-$i") }
        } finally { $archive.Dispose() }
    "#;
    for shell in trusted_test_shells() {
        for (src, code) in [
            ("tar.exe -tf tiny.zip | Select-Object -First 3", 0),
            ("$r = tar --list -f tiny.zip 2>&1 | select -First 3; $r", 0),
            (
                r#"
                Set-StrictMode -Version Latest
                function Select-Object {
                    param($First)
                    if ($args) { throw "unexpected parameter" }
                    $input | Microsoft.PowerShell.Utility\Select-Object -First $First
                }
                tar.exe -tf tiny.zip | Select-Object -First 3
                "#,
                0,
            ),
            (
                r#"tar.exe -tf tiny.zip "entry-*" missing | Select-Object -First 3; "unexpected""#,
                1,
            ),
        ] {
            let result = run_trusted_fixture(&shell, &format!("{ARCHIVE}\n{src}"));
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
            assert_eq!(
                String::from_utf8_lossy(&result.stdout)
                    .lines()
                    .collect::<Vec<_>>(),
                ["entry-1", "entry-2", "entry-3"],
                "{shell:?} {src} {result:?}"
            );
            if code != 0 {
                assert!(
                    String::from_utf8_lossy(&result.stderr).contains("missing"),
                    "{result:?}"
                );
            }
        }
    }
}

#[test]
fn trusted_powershell_preserves_select_short_circuit_and_real_negative_exit() {
    for shell in trusted_test_shells() {
        let result = run_trusted_fixture(
            &shell,
            r#"
            function tar { 1; throw 'unexpected drain' }
            tar -tf any | Select-Object -First 1
            tar -tf any | Select-Object -First 1 -Wait:$false
            cmd.exe /d /c exit -1 | Select-Object -First 1
            "unexpected"
            "#,
        );
        assert_eq!(result.status.code(), Some(-1), "{shell:?} {result:?}");
        assert_eq!(
            String::from_utf8_lossy(&result.stdout)
                .lines()
                .collect::<Vec<_>>(),
            ["1", "1"]
        );
    }
}

#[test]
fn trusted_powershell_explains_hidden_output_without_disclosing_it() {
    for shell in trusted_test_shells() {
        for (src, hint) in [
            (
                r#"$r = cmd.exe /d /c "echo private-marker 1>&2 & exit /b 25" 2>&1; "result: $r""#,
                "Check $LASTEXITCODE",
            ),
            (
                r#"cmd.exe /d /c "echo private-marker 1>&2 & exit /b 25" 2>&1 | Out-Null"#,
                "Out-Null discards",
            ),
            (
                r#"cmd.exe /d /c "echo private-marker 1>&2 & exit /b 25" 2>$null"#,
                "redirects output",
            ),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(result.status.code(), Some(25), "{shell:?} {result:?}");
            assert!(result.stdout.is_empty(), "{result:?}");
            let err = String::from_utf8_lossy(&result.stderr);
            assert!(
                err.contains("line 1 (exit 25)") && err.contains(hint),
                "{err}"
            );
            assert!(!err.contains("private-marker"), "{err}");
        }
    }
}

#[test]
fn trusted_powershell_flushes_object_output_and_keeps_each_projection() {
    for shell in trusted_test_shells() {
        let single = run_trusted_fixture(&shell, "[pscustomobject]@{Name='single-object'}");
        assert!(single.status.success(), "{shell:?} {single:?}");
        assert!(
            String::from_utf8_lossy(&single.stdout).contains("single-object"),
            "{shell:?} {single:?}"
        );
        let result = run_trusted_fixture(
            &shell,
            r#"
            $row = [pscustomobject]@{Name="first-value"; FullName="second-value"}
            Write-Output ([pscustomobject]@{Label="intro-value"})
            "heading-zero"
            $row | Select-Object -First 1 Name
            "heading-one"
            $row | Select-Object -First 1 FullName
            "heading-two"
            "match-value" | Select-String "match" | Select-Object -First 1
            "#,
        );
        assert!(result.status.success(), "{shell:?} {result:?}");
        let stdout = String::from_utf8_lossy(&result.stdout);
        let mut remaining = stdout.as_ref();
        for marker in [
            "intro-value",
            "heading-zero",
            "first-value",
            "heading-one",
            "second-value",
            "heading-two",
            "match-value",
        ] {
            assert_eq!(stdout.matches(marker).count(), 1, "{shell:?} {result:?}");
            remaining = remaining
                .split_once(marker)
                .unwrap_or_else(|| panic!("out of order: {shell:?} {result:?}"))
                .1;
        }
    }
}

#[test]
fn trusted_powershell_flushes_before_failure_without_exposing_captures() {
    for shell in trusted_test_shells() {
        let result = run_trusted_fixture(
            &shell,
            r#"
            $rows = & { [pscustomobject]@{Name="hidden"}; 42 }
            if ($rows.Count -ne 2 -or $rows[0].Name -ne "hidden") { exit 71 }
            $counter = 970011
            $counter++; ++$counter; --$counter; $counter--
            if ($counter -ne 970011) { exit 72 }
            $rows | Select-Object Name > $null
            Get-Location
            [pscustomobject]@{Name="visible"}
            cmd.exe /d /c "<nul set /p =no-newline& exit /b 0"
            "tail"
            & { cmd.exe /d /c exit 31; "unexpected" }
            "unexpected"
            "#,
        );
        assert_eq!(result.status.code(), Some(31), "{shell:?} {result:?}");
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(stdout.contains("visible"), "{shell:?} {result:?}");
        assert!(stdout.contains("no-newlinetail"), "{shell:?} {result:?}");
        assert!(!stdout.contains("97001"), "{shell:?} {result:?}");
        assert!(!stdout.contains("hidden") && !stdout.contains("unexpected"));
    }
}

#[test]
fn trusted_powershell_wrapper_preserves_exit_codes_and_ignores_exit_zero_native_stderr() {
    for shell in trusted_test_shells() {
        for (src, code) in [
            (
                r#"cmd.exe /d /c "echo informational stderr 1>&2 & exit 0""#,
                0,
            ),
            (r#"cmd.exe /d /c "echo warning 1>&2 & exit 0" 2>&1"#, 0),
            ("cmd.exe /d /c exit 7", 7),
            ("Get-Item '__nonexistent_kepik_probe_path__'", 1),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
        }
    }
}

#[test]
fn trusted_powershell_security_diagnostic_keeps_policy_and_exit_intact() {
    for shell in trusted_test_shells() {
        for (src, security) in [
            (
                "throw [System.Management.Automation.PSSecurityException]::new('script-check: Access is denied.')",
                true,
            ),
            ("throw 'script-check PSSecurityException'", false),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(result.status.code(), Some(1), "{shell:?} {result:?}");
            let diagnostic = String::from_utf8_lossy(&result.stderr);
            let final_line = diagnostic.lines().next_back().unwrap();
            assert!(final_line.starts_with("[PowerShell runtime, "));
            assert!(final_line.contains("script-check"));
            assert_eq!(diagnostic.contains("Keep the current policy"), security);
            assert_eq!(diagnostic.contains("No retry, even in a child process."), security);
            if security {
                assert!(diagnostic.lines().rev().nth(1).unwrap().starts_with("PowerShell security check failed."));
                assert!(final_line.contains("Access is denied."));
            }
        }
    }
}

#[test]
fn trusted_powershell_redirects_keep_immediate_status_checks_intact() {
    for shell in trusted_test_shells() {
        for (src, code, expected) in [
            (
                r#"cmd.exe /d /c "echo info 1>&2 & exit /b 0" 2>&1; if ($?) { "continued" } else { exit 71 }"#,
                0,
                "continued",
            ),
            (
                r#"$tool='cmd.exe'; & $tool /d /c 'echo note 1>&2 & exit /b 9' 2>&1; if (!$? -and $LASTEXITCODE -eq 9) { 'handled'; exit 0 }; exit 71"#,
                0,
                "handled",
            ),
            (
                r#"cmd.exe /d /c "echo info 1>&2 & exit /b 9" 2>&1; "code=$LASTEXITCODE ok=$? again=$?"; exit 0"#,
                0,
                "code=9 ok=False again=False",
            ),
            (
                r#"$r = cmd.exe /d /c "echo info 1>&2 & exit /b 0" 2>&1; $ok = $?; if ($ok) { "captured"; $r } else { exit 71 }"#,
                0,
                "captured",
            ),
            (
                r#"cmd.exe /d /c "echo note 1>&2 & exit /b 9" 2>$null; if (!$?) { "handled"; exit 0 }; exit 71"#,
                0,
                "handled",
            ),
            (
                r#"Get-Item missing-fixture -ErrorAction SilentlyContinue 2>&1; if (!$?) { "expected-error" } else { exit 71 }"#,
                0,
                "expected-error",
            ),
            (
                r#"cmd.exe /d /c "echo note 1>&2 & exit /b 12" 2>&1; if ($true) { Get-Item missing-fixture -ErrorAction SilentlyContinue; if (!$?) { 'unreachable'; exit 0 } }"#,
                12,
                "note",
            ),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                stdout.contains(expected) && !stdout.contains("unreachable"),
                "{shell:?} {src} {result:?}"
            );
        }
    }
}

#[test]
fn trusted_powershell_keeps_the_native_status_in_the_callers_scope() {
    // A caller can inspect the status of an invocation or the exit code
    // of the program inside it. These are deliberately different branches.
    for shell in trusted_test_shells() {
        for (src, code, expected) in [
            (
                r#"& { cmd.exe /d /c "echo note 1>&2 & exit /b 9" 2>&1 }; if (!$?) { "unexpected"; exit 0 } else { "caller"; exit 7 }"#,
                7,
                "caller",
            ),
            (
                r#". { cmd.exe /d /c "echo note 1>&2 & exit /b 9" 2>&1 }; if (!$?) { "unexpected"; exit 0 } else { "caller"; exit 7 }"#,
                7,
                "caller",
            ),
            (
                r#"& { cmd.exe /d /c "echo note 1>&2 & exit /b 9" 2>&1 }; if ($LASTEXITCODE -eq 9) { "handled"; exit 0 }; exit 71"#,
                0,
                "handled",
            ),
            (
                r#"if ($true) { cmd.exe /d /c "echo note 1>&2 & exit /b 9" 2>&1 }; if (!$?) { "caught"; exit 0 }; exit 71"#,
                0,
                "caught",
            ),
            (
                r#"Set-Alias localNative cmd.exe; $a=$b=localNative /d /c "echo note 1>&2 & exit /b 9" 2>&1; $x=$y=$?; "$x,$y / $LASTEXITCODE"; exit 0"#,
                0,
                "False,False / 9",
            ),
            (
                r#"foreach ($i in 1,2) {
                    if ($i -eq 1) { cmd.exe /d /c "echo note 1>&2 & exit /b 9" 2>&1 }
                    else { cmd.exe /d /c "echo ok & exit /b 0" 2>&1 }
                    if ($?) { "success$i" } elseif ($i -ne 1) { "unexpected" }
                }; exit 0"#,
                0,
                "success2",
            ),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(
                out.contains(expected) && !out.contains("unexpected"),
                "{result:?}"
            );
            assert!(!String::from_utf8_lossy(&result.stderr).contains("Native command failed"));
        }
    }
}

#[test]
fn trusted_powershell_redirects_preserve_arguments_and_consumer_errors() {
    for shell in trusted_test_shells() {
        for (src, code, expected) in [
            (
                r#"& { param($value) cmd.exe /d /c "echo $($PSBoundParameters['value'])-$($args[0])" 2>&1 } one two"#,
                0,
                "one-two",
            ),
            (
                r#""abc" | & { cmd.exe /d /c "echo got=$($input -join '-')" 2>&1 }"#,
                0,
                "got=abc",
            ),
            (
                r#"$i=0; & "$($i++; 'cmd.exe')" /d /c "echo note $($i++)" 2>&1; "after=$i""#,
                0,
                "after=2",
            ),
            (
                r#"$i=0; cmd.exe /d /c "echo note $($i++) 1>&2" 2>&1 | ForEach-Object { "consumer=$ErrorActionPreference" }; "after=$i""#,
                0,
                "after=1",
            ),
            (
                r#"cmd.exe /d /c "echo info 1>&2" 2>&1 | ForEach-Object { Get-Item .\missing-probe; 'unexpected' }; 'unexpected'; exit 0"#,
                1,
                "",
            ),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(
                out.contains(expected) && !out.contains("unexpected"),
                "{result:?}"
            );
            if expected == "after=1" {
                assert!(out.contains("consumer=Stop"), "{result:?}");
            }
        }
    }
}

#[test]
fn trusted_powershell_distinguishes_native_warnings_from_failed_pipeline_stages() {
    for shell in trusted_test_shells() {
        for (src, code, marker) in [
            (
                r#"cmd.exe /d /c "echo leaf" 2>&1 | Get-Item -ErrorAction SilentlyContinue; if (!$?) { "consumer-failed"; exit 0 }; exit 71"#,
                0,
                "consumer-failed",
            ),
            (
                r#"cmd.exe /d /c "echo missing-fixture 1>&2 & exit /b 0" 2>&1 | Get-Item -ErrorAction Ignore; if (!$?) { "consumer-failed"; exit 0 }; exit 71"#,
                0,
                "consumer-failed",
            ),
            (
                r#"cmd.exe /d /c "echo note 1>&2 & exit /b 0" 2>&1 | ForEach-Object { "prefix $_" }; "status=$? code=$LASTEXITCODE""#,
                0,
                "status=True code=0",
            ),
            (
                r#"$tool='cmd.exe'; & $tool /d /c "echo note 1>&2 & exit /b 0" 2>&1 | ForEach-Object { "preference=$ErrorActionPreference" }; if (!$?) { exit 71 }"#,
                0,
                "preference=Stop",
            ),
            (
                r#"$tool='cmd.exe'; & $tool /d /c "echo note 1>&2 & exit /b 0" 2>&1 | ForEach-Object { Get-Item .\missing-probe; 'unexpected' }; $status=$?; 'unexpected'; exit 0"#,
                1,
                "",
            ),
            (
                r#"& { param($value) cmd.exe /d /c "echo $($PSBoundParameters['value'])-$($args[0])" 2>&1 | ForEach-Object { $_ }; if (!$?) { exit 71 } } one two"#,
                0,
                "one-two",
            ),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(
                out.contains(marker) && !out.contains("unexpected"),
                "{shell:?} {src} {result:?}"
            );
        }
    }
}

#[test]
fn trusted_powershell_stop_parsing_keeps_literal_arguments_and_line_numbers() {
    for shell in trusted_test_shells() {
        let literal = "cmd.exe /d /c --% echo untouched; echo literal";
        for (newline, line) in [("\n", 2), ("\r\n# comment\r\n", 3)] {
            let result = run_trusted_fixture(
                &shell,
                &format!("{literal}{newline}Get-Item .\\missing-probe"),
            );
            assert_eq!(result.status.code(), Some(1), "{shell:?} {result:?}");
            assert_eq!(
                String::from_utf8_lossy(&result.stdout).trim(),
                "untouched; echo literal"
            );
            let err = String::from_utf8_lossy(&result.stderr);
            assert!(
                err.contains(&format!("PowerShell runtime, line {line},")),
                "{err}"
            );
        }
        for src in [
            "$v=cmd.exe /d /c --% exit /b 9",
            "cmd.exe /d /c --% exit /b 9\ncmd.exe /d /c \"echo unexpected\" | Select-Object -First 1\nexit 0",
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(result.status.code(), Some(9), "{shell:?} {src} {result:?}");
            assert!(result.stdout.is_empty(), "{result:?}");
        }
    }
}

#[test]
fn trusted_powershell_enumeration_checks_native_failure_before_continuing() {
    // Invalid read selector makes this independent of elevation and the
    // contents of the actual boot store. Never issue a mutating operation.
    for shell in trusted_test_shells() {
        let listing = r#"bcdedit.exe /enum __kepik_invalid_selector__ 2>&1"#;
        let direct = run_trusted_fixture(&shell, listing);
        assert!(!direct.status.success());
        for selector in ["select", "Select-Object"] {
            let pipeline = format!("{listing} | {selector} -First 1");
            let result = run_trusted_fixture(&shell, &format!(r#"{pipeline}; "unexpected""#));
            assert_eq!(result.status.code(), direct.status.code(), "{shell:?}");
            assert!(!String::from_utf8_lossy(&result.stdout).contains("unexpected"));
            assert!(!String::from_utf8_lossy(&result.stderr).contains("may be stale"));
            let handled = run_trusted_fixture(
                &shell,
                &format!(
                    r#"{pipeline}; if ($LASTEXITCODE) {{ "handled"; exit 0 }} else {{ exit 19 }}"#
                ),
            );
            assert!(handled.status.success(), "{shell:?}");
            assert!(String::from_utf8_lossy(&handled.stdout).contains("handled"));
        }
        let shadowed = run_trusted_fixture(
            &shell,
            r#"function bcdedit { "read-1"; throw "must-not-drain" }
            bcdedit /enum | select -First 1
            "ok""#,
        );
        assert!(shadowed.status.success(), "{shell:?} {shadowed:?}");
        assert!(String::from_utf8_lossy(&shadowed.stdout).contains("ok"));
    }
}

#[test]
fn trusted_powershell_only_waits_for_literal_system_listings() {
    // Parse examples as data, including the executable shadow controls.
    // No program from this list is executed.
    const CHECK: &str = r#"
        $system = [Environment]::SystemDirectory
        $cases = @(
            @('cmd.exe', 'cmd /d /c "echo message 1>&2 & exit /b 7"', $true),
            @('cmd.exe', 'cmd /c "echo one"', $false),
            @('cmd.exe', 'cmd /d /c "echo $line"', $false),
            @('cmd.exe', 'cmd /d /c "echo %NAME%"', $false),
            @('cmd.exe', 'cmd /d /c "echo one & other-command"', $false),
            @('cmd.exe', 'cmd /d /c "echo one" more', $false),
            @('cmd.exe', 'cmd /d /c "echo one > output"', $false),
            @('cmd.exe', 'cmd /d /c "echo one | other-command"', $false),
            @('cmd.exe', 'cmd /d /c "echo one!later!"', $false),
            @('cmd.exe', 'cmd /d /c "echo one^&echo two"', $false),
            @('cmd.exe', "cmd /d /c 'echo one`nother-command'", $false),
            @('tar.exe', 'tar -tf -', $false),
            @('tar.exe', 'tar --list', $false),
            @('tar.exe', 'tar -tf $archive @options', $false),
            @('tar.exe', 'tar -tf data.zip -T -', $false),
            @('tar.exe', 'tar -tf NUL.txt', $false),
            @('bcdedit.exe', 'bcdedit /enum "{bootmgr}"', $true),
            @('bcdedit.exe', 'bcdedit /enum $option', $false),
            @('bcdedit.exe', 'bcdedit /enum @options', $false),
            @('bcdedit.exe', 'bcdedit /enum all /store elsewhere', $false)
        )
        foreach ($case in $cases) {
            $cmd = [System.Management.Automation.Language.Parser]::ParseInput($case[1],[ref]$null,[ref]$null).EndBlock.Statements[0].PipelineElements[0]
            $actual = & $script:KepikFinite ($system + '\' + $case[0]) $cmd.CommandElements
            if ($case[2] -ne $actual) { "unexpected $($case[1]): $actual"; exit 79 }
            if (& $script:KepikFinite ('C:\Other\' + $case[0]) $cmd.CommandElements) { "unexpected other executable"; exit 78 }
        }
        "validated $($cases.Count) pairs"
        exit 0
    "#;
    for shell in trusted_test_shells() {
        let result = run_trusted_fixture(&shell, CHECK);
        assert!(result.status.success(), "{shell:?} {result:?}");
        assert_eq!(
            String::from_utf8_lossy(&result.stdout).trim(),
            "validated 20 pairs"
        );
    }
}

#[test]
fn trusted_powershell_finite_native_prefixes_keep_the_exit_and_explicit_handlers() {
    for shell in trusted_test_shells() {
        for (src, code, expected) in [
            (
                r#"cmd.exe /d /c "echo one" | Select-Object -First 1
                   cmd.exe /d /c "echo two" | Select-Object -First 1"#,
                0,
                "two",
            ),
            (
                r#"cmd.exe /d /c "echo note 1>&2 & exit /b 7" 2>&1 | Select-Object -First 1; "unexpected"; exit 0"#,
                7,
                "note",
            ),
            (
                r#"cmd.exe /d /c "echo note 1>&2 & exit /b 7" 2>&1 | select -First 1; if ($LASTEXITCODE -eq 7) { "handled"; exit 0 }; exit 71"#,
                0,
                "handled",
            ),
            (
                r#"cmd.exe /d /c "echo note 1>&2 & exit /b 7" 2>&1 | select -First 1; if (!$?) { "checked"; exit 0 }; exit 71"#,
                0,
                "checked",
            ),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(
                out.contains(expected) && !out.contains("unexpected"),
                "{result:?}"
            );
            if expected == "two" {
                assert_eq!(
                    out.lines().map(str::trim).collect::<Vec<_>>(),
                    ["one", "two"]
                );
            }
            assert!(!String::from_utf8_lossy(&result.stderr).contains("may be stale"));
        }
    }
}

#[test]
fn powershell_runner_leaves_room_on_the_windows_command_line() {
    for isolated in [false, true] {
        let runner = powershell_runner(isolated);
        assert!(!runner.contains("\n#") && !runner.contains("\n "));
        assert!(!runner.contains("@'") && !runner.contains("@\""));
        let units = quote(&runner).encode_utf16().count();
        assert!(units < 28_000, "{units}");
    }
}

/// Run each script as written. A program that succeeds with a warning, or a
/// status the script checks itself, must never stop the rest of it.
#[test]
fn trusted_powershell_never_fails_a_script_for_a_warning_or_a_checked_status() {
    let warn = r#"cmd.exe /d /c "echo out& echo warn 1>&2""#;
    for shell in trusted_test_shells() {
        for (src, expected) in [
            // Native stderr merged anywhere, not only in a direct statement.
            (format!("$x = ({warn} 2>&1 | Out-String).Trim(); \"n=$($x.Length -gt 3)\""), "n=True"),
            (format!("function Run {{ {warn} 2>&1 }}; $x = Run; \"n=$(@($x).Count)\""), "n=2"),
            (format!("function Run {{ {warn} 2>$null }}; $x = Run; \"n=$(@($x).Count)\""), "n=1"),
            (format!("function Run {{ [CmdletBinding()]param() {warn} 2>&1 }}; $x=Run; \"n=$(@($x).Count)\""), "n=2"),
            (format!("# ErrorActionPreference\nfunction Run {{ {warn} 2>&1 }}; $x=Run; \"n=$(@($x).Count)\""), "n=2"),
            (format!("$note='PSDefaultParameterValues'; function Run {{ {warn} 2>&1 }}; $x=Run; \"n=$(@($x).Count)\""), "n=2"),
            (format!("$x = 1..2 | ForEach-Object {{ {warn} 2>&1 }}; \"n=$($x.Count)\""), "n=4"),
            (format!("$sb = {{ {warn} 2>&1 }}; $x = & $sb; \"n=$(@($x).Count)\""), "n=2"),
            (format!("if ({warn} 2>&1) {{ 'yes' }}"), "yes"),
            // Advanced functions that call each other or run a script block.
            (format!("function In {{ [CmdletBinding()]param() {warn} 2>&1 }}; function Out {{ [CmdletBinding()]param() In }}; $x=Out; \"n=$(@($x).Count)\""), "n=2"),
            (format!("function In {{ {warn} 2>&1 }}; function Out {{ [CmdletBinding()]param() In }}; $x=Out; \"n=$(@($x).Count)\""), "n=2"),
            (format!("function Out {{ [CmdletBinding()]param([scriptblock]$b) & $b }}; $x=Out {{ {warn} 2>&1 }}; \"n=$(@($x).Count)\""), "n=2"),
            (format!("\"v=$({warn} 2>&1)\"; 'end'"), "end"),
            // A script file written, then sourced, called or named by a variable.
            (format!("Set-Content t.ps1 '{warn} 2>&1'; $x = . .\\t.ps1; \"n=$(@($x).Count)\""), "n=2"),
            (format!("Set-Content t.ps1 '{warn} 2>&1'; $x = & .\\t.ps1; \"n=$(@($x).Count)\""), "n=2"),
            (format!("Set-Content t.ps1 '{warn} 2>&1'; $p='.\\t.ps1'; $x = & $p; \"n=$(@($x).Count)\""), "n=2"),
            // A plain Stop at the top repeats the default. It changes nothing.
            (format!("$ErrorActionPreference = 'Stop'\nfunction Run {{ {warn} 2>&1 }}; $x = Run; \"n=$(@($x).Count)\""), "n=2"),
            // The author's own choice also applies in a file named at run time.
            (
                "Set-Content t.ps1 '$ErrorActionPreference=\"Continue\"; Get-Item .\\missing; \"kept\"'; $p='.\\t.ps1'; & $p; exit 0".into(),
                "kept",
            ),
            // Sorting merged output by type needs the original records.
            (
                format!("$r = {warn} 2>&1; \"e=$(@($r | Where-Object {{ $_ -is [System.Management.Automation.ErrorRecord] }}).Count)\""),
                "e=1",
            ),
            // The program runs to its end instead of dying on its first warning.
            (
                r#"$x = (cmd.exe /d /c "echo warn 1>&2& echo done> finished.txt" 2>&1 | Out-String); "finished=$(Test-Path finished.txt)""#.into(),
                "finished=True",
            ),
            // A void cast has no value to print.
            (
                "$l = New-Object System.Collections.ArrayList\n[void]$l.Add(1)\n\"count $($l.Count)\"".into(),
                "count 1",
            ),
            // The script itself looks at the exit code or the captured output.
            (
                r#"$n=0; do { $n++; cmd.exe /d /c "exit 1" } while ($LASTEXITCODE -ne 0 -and $n -lt 3); "tries=$n"; exit 0"#.into(),
                "tries=3",
            ),
            (
                r#"$n=0; do { $n++; cmd.exe /d /c "exit 1" } until (${global:LASTEXITCODE} -eq 0 -or $n -eq 3); "tries=$n"; exit 0"#.into(),
                "tries=3",
            ),
            (
                r#"$o = cmd.exe /d /c "exit 1"; if ($o) { 'got' } else { "empty, code $LASTEXITCODE" }; exit 0"#.into(),
                "empty, code 1",
            ),
            (
                r#"$o = cmd.exe /d /c "exit 1"; if ($o -eq 'x') { 'x' } elseif ($LASTEXITCODE -ne 0) { "code $LASTEXITCODE" }; exit 0"#.into(),
                "code 1",
            ),
            (
                "$t = where.exe __kepik_missing_tool__ 2>$null\nif ($t) { 'found' } else { 'missing' }\nexit 0".into(),
                "missing",
            ),
            (
                r#"$o = cmd.exe /d /c "exit 1"; $s = if ($o) { 'present' } else { 'absent' }; "s=$s"; exit 0"#.into(),
                "s=absent",
            ),
            (
                r#"$o = cmd.exe /d /c "exit 1"; switch ($o) { 'x' { 'x' } default { 'none' } }; "after"; exit 0"#.into(),
                "after",
            ),
            (
                r#"Push-Location .; cmd.exe /d /c "exit 1"; Pop-Location; Write-Host 'back'; if ($LASTEXITCODE -ne 0) { "code $LASTEXITCODE" }; exit 0"#.into(),
                "code 1",
            ),
            // A module function used as an optional lookup.
            (
                r#"cmd.exe /d /c "exit 1"; if ($LASTEXITCODE) { 'handled' }; $h = Get-FileHash .\missing -ErrorAction SilentlyContinue; "after"; exit 0"#.into(),
                "after",
            ),
            // The preference chosen for a function also applies inside it.
            (
                "function Find-It { [CmdletBinding()] param() Write-Error 'none'; 'continued' }\nFind-It -ErrorAction SilentlyContinue".into(),
                "continued",
            ),
            (
                "function Find-It { [CmdletBinding()]param() Write-Error 'none'; 'continued' }; Find-It -ErrorAction Continue".into(),
                "continued",
            ),
            (
                "function Run { [CmdletBinding()]param() $null = cmd.exe /d /c \"echo w 1>&2\" 2>&1; $PSBoundParameters.ContainsKey('ErrorAction') }; Run".into(),
                "False",
            ),
            (
                "function Inner { [CmdletBinding()]param() Write-Error 'inner-err'; 'inner-ok' }; function Outer { [CmdletBinding()]param() Inner; 'outer-ok' }; Outer -ErrorAction Continue".into(),
                "outer-ok",
            ),
            (
                r#"set ErrorActionPreference Continue; Get-Item .\missing; "after"; exit 0"#.into(),
                "after",
            ),
            (
                r#"${Variable:ErrorActionPreference} = 'Continue'; Get-Item .\missing; "after"; exit 0"#.into(),
                "after",
            ),
            (
                r#"clv ErrorActionPreference; Get-Item .\missing; "after"; exit 0"#.into(),
                "after",
            ),
            (
                r#"[ValidateNotNull()][string]$x = cmd.exe /d /c "exit 1"; if ($x) { 'got' } else { 'empty' }; exit 0"#.into(),
                "empty",
            ),
            (
                r#"[string]$local:o = cmd.exe /d /c "exit 1"; if ($o) { 'got' } else { 'empty' }; exit 0"#.into(),
                "empty",
            ),
        ] {
            let result = run_trusted_fixture(&shell, &src);
            assert_eq!(result.status.code(), Some(0), "{shell:?} {src} {result:?}");
            assert!(
                String::from_utf8_lossy(&result.stdout).contains(expected),
                "{shell:?} {src} {result:?}"
            );
        }
    }
}

/// Choices the script made must not leave traces of the runner behind.
#[test]
fn trusted_powershell_errors_stay_quiet_and_never_show_the_runner() {
    for shell in trusted_test_shells() {
        let quiet = run_trusted_fixture(
            &shell,
            "function F { [CmdletBinding()]param() Get-Item .\\missing; 'ok' }\ncmd.exe /d /c \"echo w 1>&2\" 2>$null\nF -ErrorAction SilentlyContinue",
        );
        assert_eq!(quiet.status.code(), Some(0), "{shell:?} {quiet:?}");
        assert!(String::from_utf8_lossy(&quiet.stdout).contains("ok"));
        assert!(quiet.stderr.is_empty(), "{shell:?} {quiet:?}");
        for src in [
            "try {\n Copy-Item .\\missing .\\x -ErrorAction Stop\n 'x'\n} catch { $_ }",
            "$ErrorActionPreference='Continue'\nGet-Item .\\missing\n'x'\nexit 0",
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(result.status.code(), Some(0), "{shell:?} {src} {result:?}");
            let shown = [result.stdout, result.stderr].concat();
            let shown = String::from_utf8_lossy(&shown);
            assert!(shown.contains("missing"), "{shell:?} {shown}");
            for inserted in ["Kepik", "LASTEXI", "Out-Default"] {
                assert!(!shown.contains(inserted), "{shell:?} {src} {shown}");
            }
        }
    }
}

/// `-First` can follow a filter. Ending the program early is not its failure.
#[test]
fn trusted_powershell_reading_the_first_filtered_rows_is_not_a_failure() {
    let rows = r#"cmd.exe /d /c "for /l %i in (1,1,60000) do @echo %i""#;
    for shell in trusted_test_shells() {
        for tail in [
            "Select-String 1 | Select-Object -First 2; 'done'",
            "Where-Object { $_ -match 1 } | Select-Object -First 2; 'done'",
            "Select-Object -First 2; if ($?) { 'done' }",
        ] {
            let src = format!("{rows} 2>&1 | {tail}");
            let result = run_trusted_fixture(&shell, &src);
            assert_eq!(result.status.code(), Some(0), "{shell:?} {src} {result:?}");
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(out.contains("done"), "{shell:?} {src} {result:?}");
        }
        // The same filter still lets a real failure through.
        let failed = run_trusted_fixture(
            &shell,
            r#"cmd.exe /d /c "echo 1& exit /b 5" | Where-Object { $_ } | Select-Object -First 9; 'never'"#,
        );
        assert_eq!(failed.status.code(), Some(5), "{shell:?} {failed:?}");
        assert!(!String::from_utf8_lossy(&failed.stdout).contains("never"));
    }
}

#[test]
fn trusted_powershell_still_stops_on_every_real_error() {
    for shell in trusted_test_shells() {
        for (src, code) in [
            ("Get-Item .\\missing", 1),
            ("function R { Get-Content .\\missing }; R", 1),
            ("1..2 | ForEach-Object { Get-Content .\\missing }", 1),
            ("Invoke-Expression 'Get-Item .\\missing'", 1),
            (
                "$ErrorActionPreference = 'Stop'; $x = cmd.exe /d /c ver 2>&1; Get-Item .\\missing",
                1,
            ),
            // A constant operator or method around a program hides nothing.
            (
                r#"$v = (cmd.exe /d /c "echo a& exit /b 3") -replace 'a','b'"#,
                3,
            ),
            (
                r#"$v = (cmd.exe /d /c "echo a,b& exit /b 3").Split(',')"#,
                3,
            ),
            ("function F { Write-Error 'bad' }; F", 1),
            (
                r#"function Find-It { [CmdletBinding()]param() Get-Item .\missing }; Find-It"#,
                1,
            ),
            (
                r#"function Find-It { [CmdletBinding()]param() Write-Error 'none'; 'continued' }; Find-It -ErrorAction Continue; Get-Item .\missing"#,
                1,
            ),
            (
                r#"function Bad { [CmdletBinding()]param() $PSCmdlet.WriteError([Management.Automation.ErrorRecord]::new([Exception]::new('boom'),'E','InvalidOperation',$null)); 'continued' }; Bad"#,
                1,
            ),
            (
                r#"function Take-Int { [CmdletBinding()]param([Parameter(ValueFromPipeline)][int]$n) process { $n } }; 'not-an-int' | Take-Int"#,
                1,
            ),
            (
                r#"function MyFunc { [CmdletBinding()]param() 'body' }; 'a' | MyFunc"#,
                1,
            ),
            ("__kepik_missing_command__", 1),
            ("$o = __kepik_missing_command__ 2>&1", 1),
            ("[int]::Parse('x')", 1),
            ("$z = 0; 1 / $z", 1),
            ("'{bad' | ConvertFrom-Json", 1),
            ("Get-FileHash .\\missing", 1),
            ("$o = cmd.exe /d /c exit 7; if (Test-Path .) { 'unrelated' }", 7),
            (
                "cmd.exe /d /c exit 7; foreach ($i in 1..2) { cmd.exe /d /c exit 0; if ($LASTEXITCODE) { 'x' } }",
                7,
            ),
        ] {
            let result = run_trusted_fixture(&shell, &format!("{src}\n'unexpected'"));
            assert_eq!(result.status.code(), Some(code), "{shell:?} {src} {result:?}");
            assert!(
                !String::from_utf8_lossy(&result.stdout).contains("un"),
                "{shell:?} {src} {result:?}"
            );
            // A redirect elsewhere in the script selects another error mode
            // on Windows PowerShell. It must not hide these failures.
            let src = format!("cmd.exe /d /c \"echo w 1>&2\" 2>$null\n{src}");
            let result = run_trusted_fixture(&shell, &format!("{src}\n'unexpected'"));
            // Known limit of that mode: an error an advanced function
            // reports without throwing is displayed, and the script goes on.
            let reported = shell.ends_with(SHELL)
                && ["$PSCmdlet.WriteError", "| Take-Int", "| MyFunc"]
                    .iter()
                    .any(|call| src.contains(call));
            let code = if reported { 0 } else { code };
            assert_eq!(result.status.code(), Some(code), "{shell:?} {src} {result:?}");
            assert_eq!(
                String::from_utf8_lossy(&result.stdout).contains("un"),
                reported,
                "{shell:?} {src} {result:?}"
            );
            assert!(!reported || !result.stderr.is_empty(), "{src} {result:?}");
        }
    }
}

#[test]
fn trusted_powershell_grouped_native_failures_keep_the_callers_checks() {
    // The computed exit code also detects repeated argument evaluation.
    let native = r#"$tool='cmd.exe'; $n=0; [string]$x=(& $tool /d /c "echo warning 1>&2&echo out&exit /b $($n++;16+$n)" 2>&1 | Out-String).Trim()"#;
    for shell in trusted_test_shells() {
        for src in [
            native,
            r#"$x=(cmd.exe /d /c "echo x&exit /b 17" 2>&1) -join ','"#,
            r#"$x=(cmd.exe /d /c "echo x&exit /b 17").Length"#,
            r#"$x=(cmd.exe /d /c "echo x&exit /b 17")[0]"#,
            r#"[void](cmd.exe /d /c "echo x&exit /b 17")"#,
            r#"$x=[string](cmd.exe /d /c "echo a&exit /b 17").Trim()"#,
            r#"$x=[string](cmd.exe /d /c "echo a&exit /b 17")[0]"#,
            r#"[void][string](cmd.exe /d /c "echo a&exit /b 17")"#,
            r#"$x=(cmd.exe /d /c "echo a b&exit /b 17").Split() -join ','"#,
            r#"($a=cmd.exe /d /c "echo a&exit /b 17")"#,
        ] {
            let result = run_trusted_fixture(&shell, &format!("{src}; 'unexpected'; exit 0"));
            assert_eq!(result.status.code(), Some(17), "{shell:?} {src} {result:?}");
            assert!(!String::from_utf8_lossy(&result.stdout).contains("unexpected"));
        }
        for (check, expected) in [
            (r#""checked=$n/$LASTEXITCODE""#, "checked=1/17"),
            (r#"if ($x) { "checked=$n" }"#, "checked=1"),
        ] {
            let result = run_trusted_fixture(&shell, &format!("{native}; {check}; exit 0"));
            assert!(result.status.success(), "{shell:?} {check} {result:?}");
            assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), expected);
        }
    }
}

#[test]
fn trusted_powershell_cut_keeps_a_producer_exit_observed_before_cancellation() {
    // Windows PowerShell can receive a real exit before stopping the
    // producer. Let cmd finish while the first row is being consumed.
    let windows_ps = system_dir().unwrap().join(SHELL);
    if windows_ps.is_file() {
        let result = run_trusted_fixture(
            &windows_ps,
            r#"$line='echo one&exit /b 7'
cmd.exe /d /c $line | select -First 1 | ForEach-Object { Start-Sleep -Milliseconds 50; $_ }
'unexpected'; exit 0"#,
        );
        assert_eq!(result.status.code(), Some(7), "{result:?}");
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "one");
        assert!(String::from_utf8_lossy(&result.stderr).contains("may be stale"));
    }
    // Modern PowerShell can leave an earlier, handled code in place.
    for shell in trusted_test_shells() {
        let result = run_trusted_fixture(
            &shell,
            r#"cmd.exe /d /c exit 17; $handled=$LASTEXITCODE; $line='echo one'; $x=(cmd.exe /d /c $line | select -First 1); "after=$handled"; exit 0"#,
        );
        assert!(result.status.success(), "{shell:?} {result:?}");
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "after=17");
    }
}

/// Reading a few rows ends the producer early. That says nothing about the
/// program, so later statements run and a final listing succeeds.
#[test]
fn trusted_powershell_reading_the_first_rows_is_not_a_failure() {
    let list = r#"cmd.exe /c "for /l %i in (1,1,60000) do @echo line %i" | Select-Object -First 2"#;
    for shell in trusted_test_shells() {
        for (src, expected) in [
            (format!("{list}; 'after'; exit 0"), "after"),
            (list.to_owned(), "line 2"),
            (format!("$x = {list}; \"got $($x.Count)\""), "got 2"),
        ] {
            let result = run_trusted_fixture(&shell, &src);
            assert_eq!(result.status.code(), Some(0), "{shell:?} {src} {result:?}");
            assert!(String::from_utf8_lossy(&result.stdout).contains(expected));
            assert!(String::from_utf8_lossy(&result.stderr).contains("may be stale"));
        }
    }
}

#[test]
fn trusted_powershell_short_circuit_diagnosis_is_scoped_to_native_prefixes() {
    for shell in trusted_test_shells() {
        // An expanded argument is not proof of a finite producer.
        let prompt = r#"
            $prefix = 'echo'
            cmd.exe /d /c "$prefix one" | Select-Object -First 1
            cmd.exe /d /c "$prefix two" | Select-Object -First 1
            exit 0
        "#;
        let result = run_trusted_fixture(&shell, prompt);
        assert!(result.status.success(), "{shell:?} {result:?}");
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert_eq!(
            stdout.lines().map(str::trim).collect::<Vec<_>>(),
            ["one", "two"]
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(
            stderr.matches("$LASTEXITCODE may be stale").count(),
            1,
            "{shell:?} {result:?}"
        );
        for (source, code) in [
            (
                r#"$line='echo one'; cmd.exe /d /c "$line" | Select-Object -First 3; cmd.exe /d /c exit -1"#,
                -1,
            ),
            (r#"cmd.exe /d /c exit -1 | Select-Object -First 1"#, -1),
            (
                r#"cmd.exe /d /c "echo one" | Select-Object -First 1 -Wait:$false; exit 0"#,
                0,
            ),
            (
                r#"cmd.exe /d /c "echo first & exit /b 7" | Select-Object -First 1 -Wait; "unexpected""#,
                7,
            ),
            (r#"Get-ChildItem . | Select-Object -First 1"#, 0),
            (
                r#"function Select-Object { param($First) 'custom' }; cmd.exe /d /c "echo first" | Select-Object -First 1"#,
                0,
            ),
        ] {
            let result = run_trusted_fixture(&shell, source);
            assert_eq!(result.status.code(), Some(code), "{shell:?} {result:?}");
            assert!(!String::from_utf8_lossy(&result.stderr).contains("may be stale"));
            assert!(!String::from_utf8_lossy(&result.stdout).contains("unexpected"));
        }
    }
}

#[test]
fn trusted_powershell_stops_unhandled_failures_before_follow_up_commands() {
    for shell in trusted_test_shells() {
        for (src, code) in [
            (
                "cmd.exe /d /c exit 18; 'unexpected'; cmd.exe /d /c exit 0",
                18,
            ),
            ("Get-Item missing; 'unexpected'; cmd.exe /d /c exit 0", 1),
            (
                r#"cmd.exe /d /c "echo warning 1>&2 & exit 23" 2>&1 | Out-String; 'unexpected'; cmd.exe /d /c exit 0"#,
                23,
            ),
        ] {
            let result = run_trusted_fixture(&shell, src);
            assert_eq!(
                result.status.code(),
                Some(code),
                "{shell:?} {src} {result:?}"
            );
            assert!(
                !String::from_utf8_lossy(&result.stdout).contains("unexpected"),
                "{result:?}"
            );
        }
    }
}

#[test]
fn trusted_powershell_does_not_blame_an_optional_lookup_for_a_handled_native_failure() {
    for shell in trusted_test_shells() {
        let result = run_trusted_fixture(
            &shell,
            r#"
            cmd.exe /d /c exit 17
            $handled = $LASTEXITCODE
            $optional = Get-Item -LiteralPath missing-fixture -ErrorAction SilentlyContinue
            Get-Command __kepik_missing_optional_tool__ -ErrorAction SilentlyContinue | Select-Object Name
            $nothing = gi missing-fixture -EA Ignore
            "continued:$handled,$LASTEXITCODE"
            exit 0
            "#,
        );
        assert_eq!(result.status.code(), Some(0), "{shell:?} {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("continued:17,17"),
            "{shell:?} {result:?}"
        );

        // Equal exit codes do not prove a stale status. The second program
        // failed in its own right and must stop the script.
        let result = run_trusted_fixture(
            &shell,
            r#"
            cmd.exe /d /c exit 17
            $handled = $LASTEXITCODE
            $captured = cmd.exe /d /c exit 17
            "unexpected"
            exit 0
            "#,
        );
        assert_eq!(result.status.code(), Some(17), "{shell:?} {result:?}");
        assert!(!String::from_utf8_lossy(&result.stdout).contains("unexpected"));
    }
}

#[test]
fn trusted_powershell_classifies_a_dynamic_lookup_at_invocation_time() {
    for shell in trusted_test_shells() {
        let result = run_trusted_fixture(
            &shell,
            r#"
            $getter = 'Get-Item'
            $count = 0
            cmd.exe /d /c exit 17
            $handled = $LASTEXITCODE
            & $getter $($getter='cmd.exe'; $count++; 'missing-fixture') -ErrorAction Ignore
            "continued:$handled,$LASTEXITCODE count=$count tool=$getter"
            exit 0
            "#,
        );
        assert_eq!(result.status.code(), Some(0), "{shell:?} {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stdout)
                .contains("continued:17,17 count=1 tool=cmd.exe"),
            "{shell:?} {result:?}"
        );

        let result = run_trusted_fixture(
            &shell,
            r#"
            $tool = 'cmd.exe'
            cmd.exe /d /c exit 17
            $handled = $LASTEXITCODE
            & $tool /d /c $($tool='Get-Item'; 'exit 17')
            'unexpected'
            exit 0
            "#,
        );
        assert_eq!(result.status.code(), Some(17), "{shell:?} {result:?}");
        assert!(!String::from_utf8_lossy(&result.stdout).contains("unexpected"));
    }
}

#[test]
fn trusted_powershell_keeps_host_profile_optional_queries_and_explicit_handlers() {
    for shell in trusted_test_shells() {
        let result = run_trusted_fixture(
            &shell,
            r#"
            if ($env:KEPIK_EXEC_SOURCE -or $env:USERPROFILE -eq $env:HOME) { exit 61 }
            if ([IO.Path]::GetFileName($env:APPDATA) -ne 'host-roaming') { exit 62 }
            if ([IO.Path]::GetFileName($env:LOCALAPPDATA) -ne 'host-local') { exit 63 }
            Get-Command __kepik_missing_optional_tool__ -ErrorAction SilentlyContinue | Select-Object Name
            cmd.exe /d /c exit 17
            if ($LASTEXITCODE -ne 17) { exit 64 }
            Write-Output 'résultat 🦔'
            cmd.exe /d /c exit 19
            if (!$?) { [Console]::Error.WriteLine('traité'); exit 0 }
            exit 65
        "#,
        );
        assert_eq!(result.status.code(), Some(0), "{shell:?} {result:?}");
        assert!(
            std::str::from_utf8(&result.stdout)
                .unwrap()
                .contains("résultat 🦔"),
            "{result:?}"
        );
        assert!(
            std::str::from_utf8(&result.stderr)
                .unwrap()
                .contains("traité"),
            "{result:?}"
        );
    }
}

/// MXC can deny a missing leaf, but rejects a missing intermediate directory
/// with ERROR_PATH_NOT_FOUND. Deny the first absent component in that case.
/// Do not create host directories or dereference a reparse point for policy setup.
fn deny_path(target: &Path) -> io::Result<String> {
    let normalized = normalize_windows_cwd(target)?;
    let mut ancestors: Vec<_> = normalized.ancestors().skip(1).collect();
    ancestors.reverse();
    for parent in ancestors {
        match parent.symlink_metadata() {
            Ok(meta)
                if meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => {}
            Ok(_) => return path(parent),
            Err(error) if error.kind() == ErrorKind::NotFound => return path(parent),
            Err(error) => return Err(error),
        }
    }
    path(&normalized).map(|p| p.replace('/', "\\"))
}

fn extend_machine_policy(
    policy: &mut FilesystemPolicy,
    access: &super::machine::MachineAccess,
    win: &str,
    cwd: &str,
) -> io::Result<()> {
    for excluded in &access.denied {
        policy.denied_paths.push(deny_path(excluded)?);
    }
    // A drive-root rule alone does not grant its descendants on this backend.
    // Grant eligible first-level directories without scanning a volume's files,
    // descending into the tree or following mounted directories.
    const RESERVED: &[&str] = &[
        "Program Files",
        "Program Files (x86)",
        "ProgramData",
        "Recovery",
        "System Volume Information",
        "$Recycle.Bin",
    ];
    for drive in &access.roots {
        policy.readonly_paths.push(path(drive)?);
        for entry in fs::read_dir(drive)? {
            let entry = entry?;
            let candidate = entry.path();
            let meta = entry.metadata()?;
            if !meta.is_dir()
                || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || !access.allows(&candidate)
                || RESERVED
                    .iter()
                    .any(|name| entry.file_name().eq_ignore_ascii_case(name))
            {
                continue;
            }
            let folder = path(&candidate)?;
            if folder.eq_ignore_ascii_case(win) {
                policy.readonly_paths.push(folder);
            } else if !folder.eq_ignore_ascii_case(cwd) {
                policy.readwrite_paths.push(folder);
            }
        }
    }
    Ok(())
}

pub(super) fn plan(
    root: &Path,
    state: &Path,
    machine: Option<&super::machine::MachineAccess>,
    command: &str,
    network: NetworkMode,
) -> io::Result<Plan> {
    if command.trim().is_empty() || command.contains('\0') {
        return Err(io::Error::new(ErrorKind::InvalidInput, "Invalid command"));
    }
    if let Some(reason) = status_for(network).reason {
        return Err(io::Error::new(ErrorKind::Unsupported, reason));
    }
    let pinned = pin(root)?;
    let cwd = path(root)?;
    let os = system_dir()?;
    let win = path(&os)?;
    let system = path(&os.join("System32"))?;
    let ps = path(&os.join(SHELL))?;
    // MXC creates a package-specific AppData tree on startup. Its private
    // scratch files must stay disposable. Publish the project data paths
    // to the command only after the container has initialized. The workspace
    // name never becomes PowerShell source.
    let line = format!(
        "{} -NoLogo -NoProfile -NonInteractive -Command {}",
        quote(&ps),
        quote(&POWERSHELL_RUNNER)
    );
    // Source is an environment value, separate from the fixed command line.
    if line.encode_utf16().count() >= 32767 {
        return Err(command_line_too_long());
    }
    check_exec_source_length(command)?;
    let mut request = base_request(line, network);
    request.working_directory = Some(cwd.clone());
    let mut policy = FilesystemPolicy {
        readwrite_paths: vec![cwd.clone()],
        denied_paths: vec![path(state)?],
        ..Default::default()
    };
    if let Some(access) = machine {
        extend_machine_policy(&mut policy, access, &win, &cwd)?;
    }
    for name in [".git", ".kepik", ".codex", ".agents"] {
        let p = root.join(name);
        if p.symlink_metadata()
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        {
            return Err(denied(
                "Protected project metadata cannot be a reparse point",
            ));
        }
        if name == ".git" {
            policy.readonly_paths.push(path(&p)?);
        } else {
            policy.denied_paths.push(path(&p)?);
        }
    }
    // The usual state path is also a protected home entry. MXC consumes
    // normalized Windows names, so deduplicate *after* stripping verbatim prefixes.
    policy
        .denied_paths
        .sort_unstable_by_key(|path| path.to_lowercase());
    policy
        .denied_paths
        .dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let mut paths = vec![
        system.clone(),
        win.clone(),
        format!(r"{system}\WindowsPowerShell\v1.0"),
        format!(r"{system}\OpenSSH"),
    ];
    let drive = os
        .ancestors()
        .last()
        .ok_or_else(|| denied("Missing system drive"))?;
    let programs = drive.join("Program Files");
    let mut tools = vec![
        programs.join("nodejs"),
        programs.join("Git"),
        programs.join("dotnet"),
        programs.join("PowerShell\\7"),
    ];
    let mut python_roots = vec![programs.clone()];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local).join("Programs");
        tools.push(base.join("Git"));
        python_roots.insert(0, base.join("Python"));
    }
    // Keep launchers paired with their interpreter. Directory enumeration
    // order must not select a different Python between two exec calls.
    let mut interpreters = Vec::new();
    for base in python_roots {
        let Ok(entries) = fs::read_dir(base) else {
            continue;
        };
        for dir in entries.flatten() {
            let name = dir.file_name();
            let Some(version) = name
                .to_str()
                .and_then(|n| n.strip_prefix("Python"))
                .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|v| v.parse::<u32>().ok())
            else {
                continue;
            };
            if dir.path().join("python.exe").is_file() {
                interpreters.push((version, dir.path()));
            }
        }
    }
    interpreters.sort_by_key(|(version, _)| std::cmp::Reverse(*version));
    tools.extend(interpreters.into_iter().map(|(_, dir)| dir));
    if let Some(host_path) = std::env::var_os("PATH") {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        for dir in std::env::split_paths(&host_path) {
            let Some(exe) = editor_executable(&dir, &programs, local.as_deref()) else {
                continue;
            };
            // The common path checks below still reject directory aliases,
            // workspace overlap and state. Reject a linked executable too.
            if exe.symlink_metadata().is_ok_and(|m| {
                m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            }) && !tools.contains(&dir)
            {
                tools.push(dir);
            }
        }
    }
    for dir in tools {
        if !dir.is_dir() {
            continue;
        }
        let real = dir.canonicalize()?;
        if normalize_windows_cwd(&real)? != dir
            || real.starts_with(state)
            || state.starts_with(&real)
            || root.starts_with(&real)
            || real.starts_with(root)
        {
            continue;
        }
        policy.readonly_paths.push(path(&dir)?);
        if dir.ends_with("Git") {
            paths.push(path(&dir.join("cmd"))?);
            continue;
        }
        paths.push(path(&dir)?);
        // Discover conventional CLI entry points within an already granted
        // runtime. Do not copy the host PATH or add writable project paths.
        for name in ["bin", "Scripts"] {
            let sub = dir.join(name);
            if sub.is_dir()
                && sub
                    .canonicalize()
                    .is_ok_and(|child| child == real.join(name))
            {
                paths.push(path(&sub)?);
            }
        }
    }
    if machine.is_some() {
        // An external alias could name a denied state file. Check both
        // independent trees on every launch, overlapping metadata I/O only.
        // Never start MXC before both checks have succeeded.
        std::thread::scope(|scope| {
            let state_scan = std::thread::Builder::new()
                .spawn_scoped(scope, || check_links(state, LinkScope::Protected))?;
            let workspace = check_links(root, LinkScope::Project);
            state_scan
                .join()
                .map_err(|_| io::Error::other("State link check failed"))??;
            workspace
        })?;
    } else {
        check_links(root, LinkScope::Project)?;
    }
    // The sandbox owns scratch space for one command. Tools keep their
    // per-user state within this project, independently of scratch cleanup.
    let profile = Arc::new(
        tempfile::Builder::new()
            .prefix(".kepik-run-")
            .tempdir_in(root)?,
    );
    let temp = path(profile.path())?;
    let home = path(&super::sandbox::project_home(root)?)?;
    // Native tools also consult machine-wide configuration. Never point
    // them at the host's data or reuse another command's machine defaults.
    let program_data = path(&profile.path().join("ProgramData"))?;
    request.filesystem = Some(policy);
    request.environment = Some(vec![
        (EXEC_SOURCE.into(), command.into()),
        ("SystemRoot".into(), win.clone()),
        ("WINDIR".into(), win),
        ("ComSpec".into(), format!(r"{system}\cmd.exe")),
        ("PATH".into(), paths.join(";")),
        ("PATHEXT".into(), EXECUTABLE_EXTENSIONS.into()),
        ("TEMP".into(), temp.clone()),
        ("TMP".into(), temp.clone()),
        ("USERPROFILE".into(), temp.clone()),
        ("HOME".into(), home),
        ("ProgramData".into(), program_data.clone()),
        ("ALLUSERSPROFILE".into(), program_data),
        // Match PowerShell's pipes without changing file encodings.
        ("PYTHONIOENCODING".into(), "utf-8".into()),
        ("APPDATA".into(), temp.clone()),
        ("LOCALAPPDATA".into(), temp),
        ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("DOTNET_CLI_TELEMETRY_OPTOUT".into(), "1".into()),
    ]);
    request.timeout_ms = Some(305_000);
    Ok(Plan {
        machine: machine.cloned(),
        root: pinned,
        kind: PlanKind::IsolatedMxc {
            request: Box::new(request),
            profile,
        },
    })
}

/// Plan a direct host PowerShell command (`TrustedHost` mode) for Full Access
/// sessions or explicitly user-approved boundary-crossing commands.
///
/// Runs the user's real PowerShell (`pwsh.exe` or `powershell.exe`) directly
/// on the host without MXC container isolation, while still pinning the
/// working directory and enforcing a Win32 Job Object for process-tree kill.
fn command_line_too_long() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "Windows command line too long. Write a project script first.",
    )
}

fn check_exec_source_length(command: &str) -> io::Result<()> {
    validate_exec_length(command, true)
        .map_err(|detail| io::Error::new(ErrorKind::InvalidInput, detail))
}

pub(super) fn plan_trusted(
    root: &Path,
    _state: &Path,
    machine: Option<&super::machine::MachineAccess>,
    command: &str,
) -> io::Result<Plan> {
    if command.trim().is_empty() || command.contains('\0') {
        return Err(io::Error::new(ErrorKind::InvalidInput, "Invalid command"));
    }
    check_exec_source_length(command)?;
    let shell = find_trusted_powershell()?;
    let pinned = pin(root)?;
    let cwd = normalize_windows_cwd(root)?;
    Ok(Plan {
        machine: machine.cloned(),
        root: pinned,
        kind: PlanKind::TrustedHost {
            shell,
            cwd,
            command: command.to_owned(),
        },
    })
}

// The SDK owns the process and its job from creation. Feed the existing
// bounded capture tasks through backpressured pipes, including read errors.
type Pipe = Box<dyn AsyncRead + Send + Unpin>;
fn pipe(mut reader: Box<dyn Read + Send>) -> Pipe {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut buf = [0; 16384];
        loop {
            let item = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => Ok(buf[..n].to_vec()),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            };
            if tx.blocking_send(item).is_err() {
                break;
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|item| (item.map(std::io::Cursor::new), rx))
    });
    Box::new(tokio_util::io::StreamReader::new(Box::pin(stream)))
}
/// RAII Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// Guarantees that cancelling, timing out, or dropping the supervisor kills
/// the entire descendant process tree for `TrustedHost` commands.
struct JobObject {
    handle: HANDLE,
}

// SAFETY: Win32 kernel job handles are thread-safe to query/terminate and
// closed once when the final Arc<JobObject> drops.
unsafe impl Send for JobObject {}
unsafe impl Sync for JobObject {}

impl JobObject {
    fn new() -> io::Result<Self> {
        // SAFETY: null security attributes and anonymous job name are valid.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is valid for its exact struct size and `handle` is live.
        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            // SAFETY: `handle` came from the successful `CreateJobObjectW`
            // above and was not stored anywhere else, so this is its only
            // owner and it is closed exactly once.
            unsafe { CloseHandle(handle) };
            return Err(err);
        }
        Ok(Self { handle })
    }

    fn assign(&self, process: HANDLE) -> io::Result<()> {
        // SAFETY: both handles are valid kernel handles owned by live objects.
        let ok = unsafe { AssignProcessToJobObject(self.handle, process) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn terminate(&self) -> io::Result<()> {
        // SAFETY: `self.handle` is a live job handle until Drop.
        let ok = unsafe { TerminateJobObject(self.handle, 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: closing the last handle also triggers KILL_ON_JOB_CLOSE.
            unsafe { CloseHandle(self.handle) };
        }
    }
}

fn format_mxc_launch_error(error: v1::Error) -> io::Error {
    // Keep the native code and failing step even when the SDK message is long.
    let detail = [error.native_code, error.operation, Some(error.message)]
        .into_iter()
        .flatten()
        .map(|field| {
            crate::storage::redaction::redact_text_serving(&super::redact::redact_text(&field))
        })
        .collect::<Vec<_>>()
        .join(": ");
    let detail: String = detail.chars().take(400).collect();
    let code = error.code;
    match code {
        v1::ErrorCode::PolicyValidation => denied(&format!(
            "The Windows sandbox rejected this command ({code:?}: {detail}). Review the command before approving it outside the sandbox or switching to Full Access."
        )),
        _ => io::Error::other(format!(
            "The Windows sandbox failed to start. The command did not run. ({code:?}: {detail})"
        )),
    }
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[test]
    fn a_failed_start_keeps_its_cause_and_asks_for_no_access() {
        let detail = "BackendError: CreateProcess failed: HRESULT 0x8007000A access denied";
        let error = format_mxc_launch_error(v1::Error::new(v1::ErrorCode::BackendError, detail));
        assert_ne!(error.kind(), ErrorKind::PermissionDenied);
        let text = error.to_string();
        assert!(
            text.contains("0x8007000A") && !text.contains("Full Access"),
            "{text}"
        );
        let error =
            format_mxc_launch_error(v1::Error::new(v1::ErrorCode::PolicyValidation, "path"));
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("Full Access"));
    }

    #[test]
    fn setup_errors_preserve_native_fields_and_redact_before_truncation() {
        for code in [
            v1::ErrorCode::BackendUnavailable,
            v1::ErrorCode::UnsupportedContainment,
            v1::ErrorCode::BackendError,
        ] {
            let mut error = v1::Error::new(code, format!("Bearer {} extra", "sentinel".repeat(90)));
            error.operation = Some("CreateProcess".into());
            error.native_code = Some("0x8007000A".into());
            let error = format_mxc_launch_error(error);
            assert_ne!(error.kind(), ErrorKind::PermissionDenied);
            let text = error.to_string();
            assert!(text.contains("0x8007000A") && text.contains("CreateProcess"));
            assert!(!text.contains("sentinel") && !text.contains("Full Access"));
        }
    }

    #[test]
    fn only_a_missing_entry_can_be_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("temporary");
        fs::write(&file, "fixture").unwrap();
        let item = fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap();
        fs::remove_file(file).unwrap();
        assert!(present(File::open(item.path())).unwrap().is_none());
        assert_eq!(
            present::<()>(Err(ErrorKind::PermissionDenied.into()))
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn pending_deletion_requires_a_second_observation() {
        let denied = || io::Error::from_raw_os_error(5);
        let mut next = [denied(), ErrorKind::NotFound.into()].into_iter();
        assert!(open_entry::<()>(|| Err(next.next().unwrap()))
            .unwrap()
            .is_none());
        assert_eq!(
            open_entry::<()>(|| Err(denied())).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        let mut next = [Err(denied()), Ok(17)].into_iter();
        assert_eq!(open_entry(|| next.next().unwrap()).unwrap(), Some(17));
    }

    #[test]
    fn the_link_check_survives_vanishing_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("sub")).unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let run = root.join("run");
                    let _ = fs::create_dir_all(&run);
                    for i in 0..20 {
                        let _ = fs::write(run.join(i.to_string()), "x");
                    }
                    let _ = fs::remove_dir_all(&run);
                }
            });
            let failed = (0..300).find_map(|_| check_links(&root, LinkScope::Project).err());
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(failed.is_none(), "{failed:?}");
        });
    }

    #[test]
    fn the_link_check_only_names_project_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(dir.path().join("outside"), "x").unwrap();
        fs::hard_link(dir.path().join("outside"), root.join("sub").join("alias")).unwrap();
        let error = check_links(&root, LinkScope::Project)
            .unwrap_err()
            .to_string();
        assert!(error.contains(r"sub\alias is hard-linked"), "{error}");
        let protected = check_links(&root, LinkScope::Protected).unwrap_err();
        assert_eq!(protected.kind(), ErrorKind::PermissionDenied);
        assert!(!protected.to_string().contains("alias"));
        assert!(check_links(&dir.path().join("missing"), LinkScope::Project).is_err());
    }
}

type Shared = Arc<Mutex<MxcProcess>>;

enum ChildInner {
    Mxc(Shared),
    Trusted {
        child: Box<tokio::process::Child>,
        job: Arc<JobObject>,
    },
}

pub(super) struct Child {
    inner: ChildInner,
    pub stdout: Option<Pipe>,
    pub stderr: Option<Pipe>,
}

enum GuardInner {
    Mxc {
        process: Shared,
        _profile: Arc<tempfile::TempDir>,
    },
    Trusted {
        job: Arc<JobObject>,
    },
}

pub(super) struct ProcessTreeGuard {
    inner: GuardInner,
    _root: File,
}

// A spawned child can already have made changes, even if stopping succeeds.
// Never publish a trusted process without its job, or report a launch refusal.
fn attach_trusted_job<T>(
    handle: Option<T>,
    assign: impl FnOnce(T) -> io::Result<()>,
    stop: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    handle
        .ok_or_else(|| io::Error::other("missing child process handle"))
        .and_then(assign)
        .map_err(|error| {
            let reason =
                format!("Failed to attach trusted host command to Win32 Job Object: {error}");
            let reason = match stop() {
                Ok(()) => reason,
                Err(stop_error) => {
                    format!("{reason}. Stopping the child also failed: {stop_error}")
                }
            };
            super::process::supervision_setup_error(io::Error::other(reason))
        })
}

#[test]
fn post_spawn_job_assignment_stops_untracked_children_and_preserves_uncertainty() {
    attach_trusted_job(
        Some(()),
        |_| Ok(()),
        || panic!("stopped a supervised child"),
    )
    .unwrap();
    for handle in [None, Some(())] {
        let mut stopped = false;
        let error = attach_trusted_job(
            handle,
            |_| Err(io::Error::other("assignment failed")),
            || {
                stopped = true;
                if handle.is_none() {
                    return Err(io::Error::other("stop failed"));
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(stopped);
        assert!(super::process::started_before_error(&error));
        if handle.is_none() {
            assert!(error.to_string().contains("missing child process handle"));
            assert!(error.to_string().contains("stop failed"));
        } else {
            assert!(error.to_string().contains("assignment failed"));
        }
    }
}

fn spawn_trusted_host(
    root: File,
    shell: &Path,
    cwd: &Path,
    command: &str,
) -> io::Result<(Child, ProcessTreeGuard)> {
    let job = Arc::new(JobObject::new()?);
    let mut cmd = tokio::process::Command::new(shell);
    cmd.args(trusted_powershell_args())
        .current_dir(cwd)
        .env("PATHEXT", host_path_ext(std::env::var_os("PATHEXT")))
        .env(EXEC_SOURCE, command)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn()?;
    attach_trusted_job(
        child.raw_handle(),
        |handle| job.assign(handle as HANDLE),
        || child.start_kill(),
    )?;
    let stdout = child.stdout.take().map(|s| Box::new(s) as Pipe);
    let stderr = child.stderr.take().map(|s| Box::new(s) as Pipe);
    Ok((
        Child {
            inner: ChildInner::Trusted {
                child: Box::new(child),
                job: job.clone(),
            },
            stdout,
            stderr,
        },
        ProcessTreeGuard {
            inner: GuardInner::Trusted { job },
            _root: root,
        },
    ))
}

pub(super) fn command_for_plan(plan: &Plan) -> io::Result<(Child, ProcessTreeGuard)> {
    let root = plan.root.try_clone()?;
    match &plan.kind {
        PlanKind::IsolatedMxc { request, profile } => {
            let mut process = v1::spawn(request.as_ref().clone(), Default::default())
                .map_err(format_mxc_launch_error)?;
            drop(process.take_stdin());
            let stdout = process.take_stdout().map(pipe);
            let stderr = process.take_stderr().map(pipe);
            let process = Arc::new(Mutex::new(process));
            Ok((
                Child {
                    inner: ChildInner::Mxc(process.clone()),
                    stdout,
                    stderr,
                },
                ProcessTreeGuard {
                    inner: GuardInner::Mxc {
                        process,
                        _profile: profile.clone(),
                    },
                    _root: root,
                },
            ))
        }
        PlanKind::TrustedHost {
            shell,
            cwd,
            command,
        } => spawn_trusted_host(root, shell, cwd, command),
    }
}

impl ProcessTreeGuard {
    pub fn terminate_sync(&self) {
        match &self.inner {
            GuardInner::Mxc { process, .. } => {
                let _ = process.lock().unwrap().kill();
            }
            GuardInner::Trusted { job } => {
                let _ = job.terminate();
            }
        }
    }
    pub async fn terminate(&self) -> io::Result<()> {
        match &self.inner {
            GuardInner::Mxc { process, .. } => process.lock().unwrap().kill(),
            GuardInner::Trusted { job } => job.terminate(),
        }
    }
}

impl Child {
    pub fn id(&self) -> Option<u32> {
        match &self.inner {
            ChildInner::Mxc(process) => Some(process.lock().unwrap().id()),
            ChildInner::Trusted { child, .. } => child.id(),
        }
    }
    pub fn start_kill(&mut self) -> io::Result<()> {
        match &mut self.inner {
            ChildInner::Mxc(process) => process.lock().unwrap().kill(),
            ChildInner::Trusted { child, job } => {
                let _ = job.terminate();
                let _ = child.start_kill();
                Ok(())
            }
        }
    }
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match &mut self.inner {
            ChildInner::Mxc(process) => {
                let mut process = process.lock().unwrap();
                if process.try_wait()?.is_none() {
                    return Ok(None);
                }
                // MXC finalizes the job (including descendants) on wait, not try_wait.
                match process.wait()? {
                    v1::WaitResult::Exited(code) => Ok(Some(ExitStatus::from_raw(code as u32))),
                    _ => Err(io::Error::new(ErrorKind::TimedOut, "MXC command timed out")),
                }
            }
            ChildInner::Trusted { child, .. } => child.try_wait(),
        }
    }
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        match &mut self.inner {
            ChildInner::Mxc(_) => loop {
                if let Some(exit) = self.try_wait()? {
                    return Ok(exit);
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            },
            ChildInner::Trusted { child, .. } => child.wait().await,
        }
    }
}
pub(super) fn pid_is_alive(pid: u32) -> bool {
    // SAFETY: query-only access, valid output pointer and one close per handle.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == 259
    }
}

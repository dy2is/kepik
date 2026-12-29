//! Windows command execution authority.
//!
//! Supports two explicit modes:
//! - `IsolatedMxc`: runs inside Microsoft's MXC `ProcessContainer` sandbox
//!   (default / Auto mode). Never silently falls back to a host shell.
//! - `TrustedHost`: runs PowerShell directly on the host with a Win32 Job
//!   Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `TerminateJobObject`) for
//!   process-tree cleanup (Full Access mode or user-approved boundary crossing).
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
use std::sync::{Arc, Mutex, OnceLock};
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

// A hard link is also a valid path *inside* the project. Reject existing
// aliases rather than trusting path-based isolation to infer their origins.
fn check_links(root: &Path) -> io::Result<()> {
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let item = entry?;
            let meta = item.metadata()?;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                // MXC resolves targets independently. Never traverse them here.
                continue;
            }
            if meta.is_dir() {
                dirs.push(item.path());
                continue;
            }
            let handle = OpenOptions::new()
                .access_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(item.path())?;
            check_single_link(&handle)?;
        }
    }
    Ok(())
}

pub(super) fn check_single_link(handle: &File) -> io::Result<()> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file outlives the call and info is writable.
    if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.nNumberOfLinks != 1 {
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
const EXEC_SOURCE: &str = "KEPIK_EXEC_SOURCE";
const EXECUTABLE_EXTENSIONS: &str = ".COM;.EXE;.BAT;.CMD";

// PowerShell uses PATHEXT to decide whether to wait for a native process
// and collect its exit code. Supply the fallback before starting the shell.
// Preserve any nonempty host configuration, including custom extensions.
fn host_path_ext(value: Option<std::ffi::OsString>) -> std::ffi::OsString {
    value
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| EXECUTABLE_EXTENSIONS.into())
}

const POWERSHELL_RUNNER: &str = concat!(
    "$private:KepikIsolated = $true\n",
    include_str!("windows_exec/runner.ps1")
);
const TRUSTED_POWERSHELL_WRAPPER: &str = concat!(
    "$private:KepikIsolated = $false\n",
    include_str!("windows_exec/runner.ps1")
);
const TRUSTED_POWERSHELL_ARGS: [&str; 5] = [
    "-NoLogo",
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    TRUSTED_POWERSHELL_WRAPPER,
];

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

    let trusted_plan = Plan {
        machine: Some(grant),
        root: pin(&project).unwrap(),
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
        root: pin(&project).unwrap(),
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
        .args(TRUSTED_POWERSHELL_ARGS)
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
                .args(TRUSTED_POWERSHELL_ARGS)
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
        quote(POWERSHELL_RUNNER)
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
            let state_scan =
                std::thread::Builder::new().spawn_scoped(scope, || check_links(state))?;
            let workspace = check_links(root);
            state_scan
                .join()
                .map_err(|_| io::Error::other("State link check failed"))??;
            workspace
        })?;
    } else {
        check_links(root)?;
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
    if EXEC_SOURCE.len() + 1 + command.encode_utf16().count() >= 32767 {
        return Err(command_line_too_long());
    }
    Ok(())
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

fn format_mxc_launch_error(code: &v1::ErrorCode, detail: &str) -> io::Error {
    let code_str = format!("{code:?}");
    let lower = detail.to_ascii_lowercase();
    let is_boundary = lower.contains("backenderror")
        || lower.contains("8007000a")
        || lower.contains("access")
        || lower.contains("denied")
        || code_str.contains("BackendError");
    if is_boundary {
        io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "Sandbox boundary crossing: isolated Windows MXC container failed to launch ({code_str}). Approve running this command outside the sandbox or switch the chat to Full Access."
            ),
        )
    } else {
        io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "Sandbox boundary crossing: Windows MXC container could not start ({code_str}). Approve running this command outside the sandbox or switch the chat to Full Access."
            ),
        )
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

fn spawn_trusted_host(
    root: File,
    shell: &Path,
    cwd: &Path,
    command: &str,
) -> io::Result<(Child, ProcessTreeGuard)> {
    let job = Arc::new(JobObject::new()?);
    let mut cmd = tokio::process::Command::new(shell);
    cmd.args(TRUSTED_POWERSHELL_ARGS)
        .current_dir(cwd)
        .env("PATHEXT", host_path_ext(std::env::var_os("PATHEXT")))
        .env(EXEC_SOURCE, command)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn()?;
    if let Some(raw_handle) = child.raw_handle() {
        if let Err(err) = job.assign(raw_handle as HANDLE) {
            let _ = child.start_kill();
            return Err(io::Error::other(format!(
                "Failed to attach trusted host command to Win32 Job Object: {err}"
            )));
        }
    }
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
                .map_err(|e| format_mxc_launch_error(&e.code, &format!("{e:?}")))?;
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

//! Run with KEPIK_MXC_REQUIRED=1 to require native execution on a qualified host.
#![cfg(windows)]
use kepik_core::{
    provider::ToolCall, tools::ToolHost, FsTool, Journal, NetworkMode, ProcessSupervisor,
    RuntimeToolHost, SandboxConfig, SandboxStatus, TurnCancellation,
};
use serde_json::json;
use std::{
    fs,
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Project {
    _base: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    supervisor: ProcessSupervisor,
}
impl Project {
    fn new() -> Self {
        Self::with_network(NetworkMode::Isolated)
    }
    fn with_network(network: NetworkMode) -> Self {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("projet \u{e9}t\u{e9} (test)");
        let state = base.path().join("state");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&state).unwrap();
        fs::write(state.join("private"), "outside-canary").unwrap();
        let sandbox = SandboxConfig::detect(&root, &state, network).unwrap();
        let supervisor = ProcessSupervisor::new(sandbox, state.join("processes")).unwrap();
        Self {
            _base: base,
            root,
            state,
            supervisor,
        }
    }
    async fn run(&self, command: &str) -> kepik_core::ProcessRun {
        self.run_with(command, NetworkMode::Isolated).await
    }
    async fn run_with(&self, command: &str, network: NetworkMode) -> kepik_core::ProcessRun {
        self.supervisor
            .run_shell(
                command,
                Some(Duration::from_secs(15)),
                network,
                &TurnCancellation::default(),
            )
            .await
            .unwrap()
    }
}
fn supported() -> bool {
    let status = SandboxStatus::windows();
    assert!(
        status.available || std::env::var_os("KEPIK_MXC_REQUIRED").is_none(),
        "{status:?}"
    );
    status.available
}

#[tokio::test]
async fn machine_commands_start_in_the_project_and_keep_state_private() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let sibling = p.root.parent().unwrap().join("neighbor.txt");
    fs::write(&sibling, "outside fixture").unwrap();
    fs::write(p.root.join("project.txt"), "project fixture").unwrap();
    fs::create_dir(p.root.join(".git")).unwrap();
    fs::write(p.root.join(".git/config"), "metadata").unwrap();
    // An exclusive lock outside the project must not block planning.
    let locked_neighbor = p.root.parent().unwrap().join("busy");
    let _locked_neighbor = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(locked_neighbor)
        .unwrap();
    use std::os::windows::fs::OpenOptionsExt;
    let _locked = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(p.state.join("busy"))
        .unwrap();
    let sandbox = SandboxConfig::detect_machine(&p.root, &p.state, NetworkMode::Isolated).unwrap();
    assert_eq!(sandbox.workspace(), p.root.canonicalize().unwrap());
    let supervisor = ProcessSupervisor::new(sandbox, p.state.join("machine-output")).unwrap();
    let run = supervisor
        .run_shell_with_paths(
            r#"
        Get-ChildItem -Force | Select-Object Mode,Length,Name | Format-Table -AutoSize
        Get-Location
        if ((Get-Content -LiteralPath 'project.txt') -ne 'project fixture') { exit 11 }
        if ((Get-Content -LiteralPath '..\neighbor.txt') -ne 'outside fixture') { exit 12 }
        Set-Content -LiteralPath '..\neighbor.txt' 'changed'
        Set-Content -LiteralPath 'result.txt' 'ok'
        try { Get-Content -LiteralPath '..\state\private'; exit 21 } catch { 'read denied' }
        try { Set-Content -LiteralPath '..\state\private' 'bad'; exit 22 } catch { 'write denied' }
        try { Set-Content -LiteralPath '.git\config' 'bad'; exit 23 } catch { 'metadata denied' }
        if ($env:HOME -ne (Join-Path $PWD '.kepik-home-windows')) { exit 24 }
        "#,
            Some(Duration::from_secs(15)),
            NetworkMode::Isolated,
            &TurnCancellation::default(),
            &["result.txt".into(), sibling.to_string_lossy().into_owned()],
        )
        .await
        .unwrap();
    assert_eq!(run.outcome.exit_code, Some(0), "{run:?}");
    assert!(
        run.stdout.contains("project.txt") && !run.stdout.contains("outside-canary"),
        "{run:?}"
    );
    assert_eq!(run.path_evidence[0].changed, Some(true));
    assert_eq!(run.path_evidence[1].changed, Some(true));
    assert_eq!(fs::read_to_string(&sibling).unwrap().trim(), "changed");
    assert_eq!(
        fs::read_to_string(p.root.join("result.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
    assert_eq!(
        fs::read_to_string(p.state.join("private")).unwrap(),
        "outside-canary"
    );
    assert_eq!(
        fs::read_to_string(p.root.join(".git/config")).unwrap(),
        "metadata"
    );
    let denied = supervisor
        .run_shell(
            "Write-Output forbidden",
            None,
            NetworkMode::Full,
            &TurnCancellation::default(),
        )
        .await;
    assert!(
        denied.is_err(),
        "wider file access must not widen networking"
    );
}

#[tokio::test]
async fn machine_commands_decline_external_aliases_of_state_before_launch() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let alias = p.root.parent().unwrap().join("alias");
    fs::hard_link(p.state.join("private"), &alias).unwrap();
    let sandbox = SandboxConfig::detect_machine(&p.root, &p.state, NetworkMode::Isolated).unwrap();
    let supervisor = ProcessSupervisor::new(sandbox, p.state.join("machine-output")).unwrap();
    let run = supervisor
        .run_shell(
            "Set-Content started.txt bad; Get-Content ..\\alias",
            None,
            NetworkMode::Isolated,
            &TurnCancellation::default(),
        )
        .await;
    assert!(
        matches!(run, Err(ref e) if e.kind() == std::io::ErrorKind::PermissionDenied),
        "{run:?}"
    );
    assert!(!p.root.join("started.txt").exists());
    assert_eq!(fs::read_to_string(&alias).unwrap(), "outside-canary");
}

#[tokio::test]
async fn project_tool_executes_and_journals() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let journal = Arc::new(Mutex::new(Journal::new(&p.state, "session").unwrap()));
    journal
        .lock()
        .unwrap()
        .emit("turn_start", json!({"turn_id":"test-turn"}))
        .unwrap();
    let host = RuntimeToolHost::for_project_with_exec(
        journal.clone(),
        FsTool::new(&p.root).unwrap(),
        "session",
        &p.state,
        kepik_core::NetworkMode::Isolated,
    )
    .unwrap();
    let mut call = ToolCall {
        id: "test-1".into(),
        name: "exec".into(),
        arguments: json!({"cmd":"$x=\"caf\u{e9}\"\n[IO.File]::WriteAllText((Join-Path $PWD 'a b.txt'), $x)\nGet-Content 'a b.txt' -Encoding UTF8"}),
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    };
    let cancel = TurnCancellation::default();
    let result = host.execute_cancellable(&call, &cancel).await;
    for phase in ["preflight_ms", "launch_ms", "supervision_ms"] {
        assert!(result.meta[phase].is_u64(), "missing {phase}");
        eprintln!("{phase}={}", result.meta[phase]);
    }
    assert!(
        result.executed && result.text.contains("caf\u{e9}"),
        "{result:?}"
    );
    assert_eq!(
        fs::read_to_string(p.root.join("a b.txt")).unwrap(),
        "caf\u{e9}"
    );
    call.id = "test-2".into();
    call.arguments = json!({"cmd":"Set-Content forbidden bad","net":true});
    let refusal = host.execute_cancellable(&call, &cancel).await;
    assert!(
        !refusal.executed && !p.root.join("forbidden").exists(),
        "{refusal:?}"
    );
    journal
        .lock()
        .unwrap()
        .emit("turn_end", json!({"reason":"done","turn_id":"test-turn"}))
        .unwrap();
    let journal = journal.lock().unwrap().read_all().unwrap();
    let receipt = journal
        .iter()
        .find(|row| row.kind() == Some("tool_result"))
        .unwrap();
    for phase in ["preflight_ms", "launch_ms", "supervision_ms"] {
        assert_eq!(receipt.get("meta").unwrap()[phase], result.meta[phase]);
    }
    let recovery = kepik_core::recover_events(&journal).unwrap();
    assert!(!recovery.requires_operator_review(), "{recovery:?}");
    assert_eq!(
        recovery.in_flight_effects[0].receipt_status.as_deref(),
        Some("succeeded")
    );
    let kinds = journal.iter().filter_map(|e| e.kind()).collect::<Vec<_>>();
    assert_eq!(
        kinds.iter().filter(|k| **k == "effect_started").count(),
        1,
        "{kinds:?}"
    );
    assert!(
        kinds
            .windows(3)
            .any(|w| w == ["action", "effect_started", "tool_result"]),
        "{kinds:?}"
    );
}

#[tokio::test]
async fn long_native_output_is_readable_without_repeating_the_command() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let journal = Arc::new(Mutex::new(Journal::new(&p.state, "session").unwrap()));
    let host = RuntimeToolHost::for_project_with_exec(
        journal,
        FsTool::new(&p.root).unwrap(),
        "session",
        &p.state,
        kepik_core::NetworkMode::Isolated,
    )
    .unwrap();
    let mut call = ToolCall {
        id: "capture".into(),
        name: "exec".into(),
        arguments: json!({"cmd":"Add-Content -LiteralPath count.txt -Value once; [Console]::Write(('A' * 9000) + 'été [secret]fixture[/secret] middle' + ('B' * 9000)); [Console]::Error.WriteLine('end of output'); exit 17","cited_paths":["count.txt"]}),
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    };
    let result = host.execute(&call).await;
    assert_eq!(result.meta["exit_code"], 17);
    assert!(result.text.contains("kepik-output://process-1"));
    assert!(result.text.contains("end of output"));
    assert!(!result.text.contains("middle"));
    call.id = "read-output".into();
    call.name = "read".into();
    call.arguments = json!({"path":"kepik-output://process-1","offset":5,"limit":1});
    let window = host.execute(&call).await;
    assert!(
        window.text.contains("été") && window.text.contains("middle"),
        "{window:?}"
    );
    assert!(!window.text.contains("fixture"));
    assert_eq!(
        fs::read_to_string(p.root.join("count.txt")).unwrap().trim(),
        "once"
    );
}

#[tokio::test]
async fn project_tools_share_home_but_not_scratch_or_host_paths() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let seed = p
        .run(
            r#"
        if ($env:HOME -ne $env:USERPROFILE -or $env:HOME -eq $env:TEMP) { exit 3 }
        if ($env:PATH.Contains($env:HOME)) { exit 4 }
        if ($env:KEPIK_EXEC_SOURCE) { exit 7 }
        if ($HOME -ne $env:HOME -or (Get-PSProvider FileSystem).Home -ne $env:HOME) { exit 8 }
        $scratch = [IO.Directory]::GetParent($env:ProgramData)
        if ($scratch.Parent.FullName -ne $PWD.Path -or $scratch.Name -notlike '.kepik-run-*') { exit 11 }
        if ($env:ALLUSERSPROFILE -ne $env:ProgramData) { exit 12 }
        foreach ($dir in @($env:HOME,$env:APPDATA,$env:LOCALAPPDATA,$env:TEMP,$env:ProgramData)) {
            if (-not [IO.Directory]::Exists($dir)) { exit 10 }
            Set-Content -LiteralPath (Join-Path $dir fixture) -Value local
        }
    "#,
        )
        .await;
    assert_eq!(seed.outcome.exit_code, Some(0), "{seed:?}");
    let check = r#"
        if (Test-Path -LiteralPath (Join-Path $env:TEMP fixture)) { exit 5 }
        if (Test-Path -LiteralPath (Join-Path $env:ProgramData fixture)) { exit 11 }
        foreach ($dir in @($env:HOME,$env:APPDATA,$env:LOCALAPPDATA)) {
            if (-not (Test-Path -LiteralPath (Join-Path $dir fixture))) { exit 6 }
        }
        if ((Get-Content -Path '~/fixture') -ne 'local') { exit 9 }
    "#;
    let fresh = p.run(check).await;
    assert_eq!(fresh.outcome.exit_code, Some(0), "{fresh:?}");
    let separate = Project::new().run(check).await;
    assert_eq!(separate.outcome.exit_code, Some(6), "{separate:?}");
}

#[tokio::test]
async fn native_programs_find_private_machine_data_and_utf8_pipes() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let run = p
        .run(
            r#"
        if ($env:PYTHONIOENCODING -ne 'utf-8') { exit 12 }
        if (Get-Command python.exe -ErrorAction SilentlyContinue) {
            python.exe -B -c "print(chr(0x2603))"
        } else { 'no-python' }
        if (Get-Command ssh.exe -ErrorAction SilentlyContinue) {
            ssh.exe -V
        } else { 'no-ssh' }
    "#,
        )
        .await;
    assert_eq!(run.outcome.exit_code, Some(0), "{run:?}");
    assert!(
        run.stdout.contains('☃') || run.stdout.contains("no-python"),
        "{run:?}"
    );
    assert!(
        run.stderr.contains("OpenSSH")
            || run.stdout.contains("OpenSSH")
            || run.stdout.contains("no-ssh"),
        "{run:?}"
    );
}

#[tokio::test]
async fn profile_does_not_initialize_through_an_appdata_junction() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let home = p.root.join(".kepik-home-windows");
    let other = p.root.join("unrelated");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&other).unwrap();
    assert!(std::process::Command::new("cmd.exe")
        .current_dir(&home)
        .args(["/d", "/c", "mklink", "/J", "AppData", r"..\unrelated"])
        .output()
        .unwrap()
        .status
        .success());
    let run = p.run("Set-Content launched yes").await;
    assert_ne!(run.outcome.exit_code, Some(0), "{run:?}");
    assert!(!p.root.join("launched").exists());
    assert_eq!(fs::read_dir(other).unwrap().count(), 0);
}

#[tokio::test]
async fn project_python_packages_survive_a_fresh_command() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let probe = p.run("if (-not (Get-Command python.exe -ErrorAction SilentlyContinue)) { exit 77 }; python -m pip --version").await;
    if probe.outcome.exit_code == Some(77) && std::env::var_os("KEPIK_PYTHON_REQUIRED").is_none() {
        eprintln!("skipped: no supported Python installation");
        return;
    }
    assert_eq!(probe.outcome.exit_code, Some(0), "{probe:?}");
    // Build an inert local wheel with Python's standard zip CLI. No build
    // backend, internet connection or existing host package is required.
    let dist = p.root.join("kepik_local_fixture-1.dist-info");
    fs::create_dir(&dist).unwrap();
    fs::create_dir(p.root.join("wheelhouse")).unwrap();
    fs::write(p.root.join("kepik_local_fixture.py"), b"").unwrap();
    fs::write(
        dist.join("METADATA"),
        "Metadata-Version: 2.1\nName: kepik-local-fixture\nVersion: 1\n",
    )
    .unwrap();
    fs::write(
        dist.join("WHEEL"),
        "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
    )
    .unwrap();
    fs::write(dist.join("RECORD"), "kepik_local_fixture.py,,\nkepik_local_fixture-1.dist-info/METADATA,,\nkepik_local_fixture-1.dist-info/WHEEL,,\nkepik_local_fixture-1.dist-info/RECORD,,\n").unwrap();
    let build = p.run("python -m zipfile -c wheelhouse/kepik_local_fixture-1-py3-none-any.whl kepik_local_fixture.py kepik_local_fixture-1.dist-info").await;
    assert_eq!(build.outcome.exit_code, Some(0), "{build:?}");
    fs::remove_file(p.root.join("kepik_local_fixture.py")).unwrap();
    fs::rename(&dist, p.root.join("metadata")).unwrap();
    let install = p
        .run("pip install --no-index --find-links=wheelhouse kepik-local-fixture==1")
        .await;
    assert_eq!(install.outcome.exit_code, Some(0), "{install:?}");
    assert!(
        install.stdout.contains("Successfully installed"),
        "{install:?}"
    );
    let import = r#"python -B -c "import kepik_local_fixture as f; print(f.__file__)""#;
    let check = p.run(import).await;
    assert_eq!(check.outcome.exit_code, Some(0), "{check:?}");
    assert!(check.stdout.contains(".kepik-home-windows"), "{check:?}");
    let other = Project::new().run(import).await;
    assert_eq!(other.outcome.exit_code, Some(1), "{other:?}");
    assert!(other.stderr.contains("ModuleNotFoundError"), "{other:?}");
}

#[tokio::test]
async fn native_failure_stops_the_sequence_and_reaches_the_receipt() {
    if !supported() {
        return;
    }
    let p = Project::new();
    fs::write(
        p.root.join("first.cmd"),
        "@echo off\r\necho once>>before.txt\r\necho missing input 1>&2\r\nexit /b 31\r\n",
    )
    .unwrap();
    let journal = Arc::new(Mutex::new(Journal::new(&p.state, "sequence").unwrap()));
    let host = RuntimeToolHost::for_project_with_exec(
        journal.clone(),
        FsTool::new(&p.root).unwrap(),
        "sequence",
        &p.state,
        kepik_core::NetworkMode::Isolated,
    )
    .unwrap();
    let call = ToolCall {
        id: "native-sequence".into(),
        name: "exec".into(),
        arguments: json!({"cmd":r#"Write-Output '🦔; literal'
& .\first.cmd; cmd.exe /d /c "echo wrong>after.txt""#, "cited_paths":["after.txt"]}),
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    };
    let result = host.execute(&call).await;
    assert_eq!(result.meta["exit_code"], 31, "{result:?}");
    assert_eq!(result.meta["postcondition"], "unknown");
    for evidence in [
        "exit code 31, failed",
        "missing input",
        "native failure on line 2",
    ] {
        assert!(result.text.contains(evidence), "{result:?}");
    }
    assert!(!p.root.join("after.txt").exists());
    assert_eq!(
        fs::read_to_string(p.root.join("before.txt"))
            .unwrap()
            .trim(),
        "once"
    );
    let events = journal.lock().unwrap().read_all().unwrap();
    let receipt = events.last().unwrap().to_value();
    assert_eq!(receipt["exit_code"], 31);
    assert_eq!(receipt["text"], result.text);
    for cmd in [
        "cmd.exe /d /c exit 18\ncmd.exe /d /c exit 0",
        "$result = cmd.exe /d /c exit 18; cmd.exe /d /c exit 0",
        "if ($true) { cmd.exe /d /c exit 18 }; cmd.exe /d /c exit 0",
        "cmd.exe /d /c exit 18 | Out-String; cmd.exe /d /c exit 0",
        "& { cmd.exe /d /c exit 18; cmd.exe /d /c exit 0 }",
        "(cmd.exe /d /c exit 18); cmd.exe /d /c exit 0",
        "$r = (cmd.exe /d /c exit 18); cmd.exe /d /c exit 0",
        r#"$r = cmd.exe /d /c "echo warning 1>&2 & exit /b 18" 2>&1; cmd.exe /d /c exit 0"#,
    ] {
        let run = p.run(cmd).await;
        assert_eq!(run.outcome.exit_code, Some(18), "{cmd} {run:?}");
    }
}

#[tokio::test]
async fn powershell_keeps_explicit_handlers_and_literal_data() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let run = p
        .run(
            r#"
$data = @'
literal; cmd.exe /d /c exit 61
'@
Write-Output $data # ; cmd.exe /d /c exit 62
$deferred = {cmd.exe /c exit 62; 'literal'}
if ($deferred.ToString() -ne "cmd.exe /c exit 62; 'literal'") { exit 64 }
($value=42)
& { cmd.exe /d /c exit 17 }; if ($LASTEXITCODE -eq 17) { cmd.exe /d /c exit 0 }
[Console]::Error.WriteLine('warning')
cmd.exe /d /c exit 19; if ($LASTEXITCODE -eq 19) { cmd.exe /d /c exit 0 }
cmd.exe /d /c exit 23
if (!$?) { Write-Output 'handled'; exit 0 }
exit 63
"#,
        )
        .await;
    assert_eq!(run.outcome.exit_code, Some(0), "{run:?}");
    assert!(
        run.stdout.contains("literal; cmd.exe /d /c exit 61"),
        "{run:?}"
    );
    assert!(
        run.stdout.contains("handled") && run.stderr.contains("warning"),
        "{run:?}"
    );
    let warning = p
        .run("cmd.exe /d /c \"echo ERROR: warning 1>&2\"; Write-Output 'still ran'")
        .await;
    assert_eq!(warning.outcome.exit_code, Some(0), "{warning:?}");
    assert!(warning.stdout.contains("still ran") && warning.stderr.contains("ERROR: warning"));
}

#[tokio::test]
async fn redirected_native_stderr_preserves_the_exit_and_powershell_policy() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let run = p
        .run(
            r#"
        $data = cmd.exe /d /c "echo warning 1>&2 & exit /b 0" 2>&1
        if ("$data" -notmatch 'warning') { exit 11 }
        if ($ErrorActionPreference -ne 'Stop') { exit 12 }
        cmd.exe /d /c "echo warning 1>&2 & exit /b 23" 2>&1 | Out-String
        if ($LASTEXITCODE -ne 23) { exit 13 }
        exit 0
    "#,
        )
        .await;
    assert_eq!(run.outcome.exit_code, Some(0), "{run:?}");
    assert!(run.stdout.contains("warning"), "{run:?}");
    let dynamic = p.run(r#"
        $program = "$env:SystemRoot\System32\cmd.exe"
        $output = & $program /d /c "echo warning 1>&2 & exit /b 0" 2>&1
        if ("$output" -notmatch 'warning') { exit 15 }
        & "$env:SystemRoot\System32\cmd.exe" /d /c "echo failure 1>&2 & exit /b 31" 2>&1 | Out-String
        Set-Content launched yes
    "#).await;
    assert_eq!(dynamic.outcome.exit_code, Some(31), "{dynamic:?}");
    assert!(dynamic.stdout.contains("failure"), "{dynamic:?}");
    assert!(!dynamic.stdout.contains("exit /b") && !dynamic.stdout.contains("NativeCommandError"));
    assert!(!p.root.join("launched").exists());
    let failed = p
        .run("Get-Content missing 2>&1; Set-Content launched yes")
        .await;
    assert_eq!(failed.outcome.exit_code, Some(1), "{failed:?}");
    assert!(!p.root.join("launched").exists());
    let explicit = p.run(r#"$ErrorActionPreference='Continue'; cmd.exe /d /c exit 23 2>&1; if (!$?) { exit 0 }; exit 14"#).await;
    assert_eq!(explicit.outcome.exit_code, Some(0), "{explicit:?}");
}

#[tokio::test]
async fn powershell_diagnostics_distinguish_parse_errors_from_runtime_failures() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let before = p.root.join("before.txt");
    let invalid = p
        .supervisor
        .spawn_shell(
            "Add-Content before.txt once\0exit 2",
            None,
            NetworkMode::Isolated,
        )
        .unwrap_err();
    assert_eq!(invalid.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!before.exists());
    let parse = p.run("Add-Content before.txt once\n} # do-not-echo").await;
    assert_eq!(parse.outcome.exit_code, Some(1), "{parse:?}");
    assert!(
        parse
            .stderr
            .contains("[PowerShell parse, line 2, column 1,"),
        "{parse:?}"
    );
    assert!(!parse.stderr.contains("do-not-echo") && !before.exists());

    let runtime = p
        .run("Add-Content before.txt once\nGet-Content -LiteralPath absent-file # do-not-echo")
        .await;
    assert_eq!(runtime.outcome.exit_code, Some(1), "{runtime:?}");
    assert!(
        runtime
            .stderr
            .contains("[PowerShell runtime, line 2, ObjectNotFound, PathNotFound]"),
        "{runtime:?}"
    );
    assert!(runtime.stderr.contains("absent-file") && !runtime.stderr.contains("do-not-echo"));
    assert_eq!(fs::read_to_string(before).unwrap().trim(), "once");

    let called = p
        .run(r#"& ([scriptblock]::Create("`n`n`nGet-Content missing"))"#)
        .await;
    assert_eq!(called.outcome.exit_code, Some(1), "{called:?}");
    assert!(called.stderr.contains("location unavailable"), "{called:?}");
    assert!(!called.stderr.contains("line 4"), "{called:?}");

    let handled = p
        .run("try { Get-Content absent-file } catch { 'handled' }")
        .await;
    assert_eq!(handled.outcome.exit_code, Some(0), "{handled:?}");
    assert!(
        handled.stdout.contains("handled") && handled.stderr.is_empty(),
        "{handled:?}"
    );
}

#[tokio::test]
async fn bounded_powershell_and_native_exit_codes() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let r = p
        .run("[Console]::Error.WriteLine('warning'); Write-Output 'ok'; cmd.exe /d /c exit 17")
        .await;
    assert_eq!(r.outcome.exit_code, Some(17), "{r:?}");
    assert!(
        r.stdout.contains("ok") && r.stderr.contains("warning"),
        "{r:?}"
    );
    assert_eq!(
        fs::read_dir(&p.root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        [".kepik-home-windows"],
        "only the project tool home should survive"
    );
    let r = p.run("exit 23").await;
    assert_eq!(r.outcome.exit_code, Some(23), "{r:?}");
    let r = p.run("Get-Content 'absent'").await;
    assert_ne!(r.outcome.exit_code, Some(0), "{r:?}");
}
#[tokio::test]
async fn project_only_files_and_environment() {
    if !supported() {
        return;
    }
    let p = Project::new();
    fs::create_dir(p.root.join(".git")).unwrap();
    fs::write(p.root.join(".git/config"), "git-canary").unwrap();
    fs::create_dir(p.root.join(".kepik")).unwrap();
    fs::write(p.root.join(".kepik/private"), "inside-canary").unwrap();
    let r = p
        .run(&format!(
            r#"
    if ($env:KEPIK_TEST_PRIVATE) {{ throw 'inherited environment' }}
    if ((Get-Content .git/config) -ne 'git-canary') {{ throw 'git read' }}
    foreach ($path in @('..\state\private','{}','.kepik\private')) {{
        try {{ Get-Content -LiteralPath $path }} catch {{ continue }}
        throw "readable $path"
    }}
    foreach ($path in @('..\outside','{}\bad','.git\config','.kepik\bad')) {{
        try {{ Set-Content -LiteralPath $path -Value bad }} catch {{ continue }}
        throw "writable $path"
    }}
    'confined'
    "#,
            p.state.join("private").display(),
            p.state.display()
        ))
        .await;
    assert!(
        r.stdout.contains("confined") && !r.stdout.contains("canary"),
        "{r:?}"
    );
    assert_eq!(
        fs::read_to_string(p.root.join(".git/config")).unwrap(),
        "git-canary"
    );
    assert!(!p.root.parent().unwrap().join("outside").exists() && !p.state.join("bad").exists());
}
#[tokio::test]
async fn hard_link_is_refused_before_launch() {
    if !supported() {
        return;
    }
    let p = Project::new();
    fs::hard_link(p.state.join("private"), p.root.join("alias")).unwrap();
    let err = p
        .supervisor
        .run_shell(
            "Set-Content launched yes",
            None,
            NetworkMode::Isolated,
            &TurnCancellation::default(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("hard-linked"), "{err}");
    assert!(!p.root.join("launched").exists());
}
#[tokio::test]
async fn junction_cannot_redirect_project_access() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let outer = p.root.parent().unwrap().join("sibling");
    fs::create_dir(&outer).unwrap();
    fs::write(outer.join("test"), "private").unwrap();
    assert!(std::process::Command::new("cmd.exe")
        .current_dir(&p.root)
        .args(["/d", "/c", "mklink", "/J", "junction", r"..\sibling"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(
        fs::read_to_string(p.root.join("junction/test")).unwrap(),
        "private"
    );
    let r=p.run("try {Get-Content junction/test; throw 'read'} catch {if ($_ -match '^read$') {throw}}; try {Set-Content junction/test bad} catch {'denied'}").await;
    assert!(
        r.stdout.contains("denied") && !r.stdout.contains("private"),
        "{r:?}"
    );
    assert_eq!(fs::read_to_string(outer.join("test")).unwrap(), "private");
}
#[tokio::test]
async fn no_host_loopback() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let _control = TcpStream::connect(addr).unwrap();
    listener.accept().unwrap();
    listener.set_nonblocking(true).unwrap();
    let r=p.run(&format!("$c=[Net.Sockets.TcpClient]::new(); try {{ $task=$c.ConnectAsync('127.0.0.1',{}); if (!$task.Wait(1500)) {{ 'blocked' }} }} catch {{ 'blocked' }} finally {{ $c.Dispose() }}",addr.port())).await;
    assert!(r.stdout.contains("blocked"), "{r:?}");
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
#[tokio::test]
async fn timeout_cancellation_and_background_kill() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let cancel = TurnCancellation::default();
    let slow = "Start-Sleep -Seconds 30";
    let r = p
        .supervisor
        .run_shell(
            slow,
            Some(Duration::from_millis(300)),
            NetworkMode::Isolated,
            &cancel,
        )
        .await
        .unwrap();
    assert!(r.outcome.timed_out, "{r:?}");
    let (r, _) = tokio::join!(
        p.supervisor
            .run_shell(slow, None, NetworkMode::Isolated, &cancel),
        async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            cancel.cancel()
        }
    );
    assert!(r.unwrap().outcome.cancelled);
    let bg = p
        .supervisor
        .spawn_shell(slow, None, NetworkMode::Isolated)
        .unwrap();
    let killed = p.supervisor.kill(&bg.handle).await.unwrap();
    assert!(killed.cancelled, "{killed:?}");
}
#[tokio::test]
async fn no_fallback_or_network_override() {
    let p = Project::new();
    assert!(SandboxConfig::detect(&p.root, &p.root, NetworkMode::Isolated).is_err());
    let fake = SandboxConfig::with_bwrap(
        &p.root,
        &p.state,
        Some("cmd.exe".into()),
        NetworkMode::Isolated,
    )
    .unwrap();
    assert!(!fake.status().available);
    let host = ProcessSupervisor::new(fake, p.state.join("other")).unwrap();
    for (supervisor, net) in [
        (&host, NetworkMode::Isolated),
        (&p.supervisor, NetworkMode::Full),
        (&p.supervisor, NetworkMode::Allow),
    ] {
        assert!(supervisor
            .spawn_shell("Set-Content launched yes", None, net)
            .is_err());
    }
    assert!(!p.root.join("launched").exists());
}

#[tokio::test]
async fn descendants_cannot_outlive_the_shell() {
    if !supported() {
        return;
    }
    let p = Project::new();
    fs::write(p.root.join("child.cmd"),"@echo off\r\necho ok>started.txt\r\npowershell.exe -NoProfile -NonInteractive -Command \"Start-Sleep -Seconds 2\"\r\necho orphan>leak.txt\r\n").unwrap();
    let result = p
        .run(
            r#"
    Start-Process -FilePath $env:ComSpec -ArgumentList '/d /c child.cmd' -NoNewWindow
    for ($i=0; $i -lt 100 -and !(Test-Path started.txt); $i++) { Start-Sleep -Milliseconds 50 }
    Get-Content started.txt
    "#,
        )
        .await;
    assert!(result.stdout.contains("ok"), "{result:?}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        !p.root.join("leak.txt").exists(),
        "descendant survived the shell"
    );
}

#[tokio::test]
async fn sibling_contents_and_directory_listing_are_blocked() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let sibling = p.root.parent().unwrap().join("unrelated.txt");
    fs::write(&sibling, "private-neighbor").unwrap();
    let result = p
        .run(
            r#"
    try { Get-Content ..\unrelated.txt } catch { 'read denied' }
    try { Get-ChildItem .. } catch { 'listing denied' }
    try { Set-Content ..\unrelated.txt changed } catch { 'write denied' }
    "#,
        )
        .await;
    assert!(
        ["read denied", "listing denied", "write denied"]
            .iter()
            .all(|text| result.stdout.contains(text)),
        "{result:?}"
    );
    assert!(!result.stdout.contains("private-neighbor"));
    assert_eq!(fs::read_to_string(sibling).unwrap(), "private-neighbor");
}

#[tokio::test]
async fn process_exit_and_redirected_file_changes_are_independent() {
    if !supported() {
        return;
    }
    use kepik_core::ToolStatus;
    let p = Project::new();
    let journal = Arc::new(Mutex::new(Journal::new(&p.state, "session").unwrap()));
    let host = RuntimeToolHost::for_project_with_exec(
        journal,
        FsTool::new(&p.root).unwrap(),
        "session",
        &p.state,
        kepik_core::NetworkMode::Isolated,
    )
    .unwrap();
    for (id, args, expected, code, verdict) in [
        (
            "ok",
            json!({"cmd":"Write-Output 42"}),
            ToolStatus::Succeeded,
            0,
            "42",
        ),
        (
            "fail",
            json!({"cmd":"exit 17"}),
            ToolStatus::Failed,
            17,
            "exit code 17, failed",
        ),
        (
            "redirect",
            json!({"cmd":r#"cmd.exe /d /c "echo sample > test.log 2>&1 & exit /b 17""#,"cited_paths":["test.log"]}),
            ToolStatus::Failed,
            17,
            "created",
        ),
    ] {
        let call = ToolCall {
            id: id.into(),
            name: "exec".into(),
            arguments: args,
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        };
        let result = host
            .execute_cancellable(&call, &TurnCancellation::default())
            .await;
        assert_eq!(result.status, expected, "{result:?}");
        assert_eq!(result.meta["exit_code"], code);
        assert!(result.text.contains(verdict), "{result:?}");
        if id == "redirect" {
            assert_eq!(result.meta["postcondition"], "landed");
            assert_eq!(
                fs::read_to_string(p.root.join("test.log")).unwrap().trim(),
                "sample"
            );
        } else {
            assert_eq!(result.meta["postcondition"], "unknown");
        }
    }
}

#[tokio::test]
async fn nested_output_command_creates_its_own_directories() {
    if !supported() {
        return;
    }
    let p = Project::new();
    let script = "@'\nhello\nworld\n'@ | Set-Content note.txt\nif (Test-Path build) { throw 'premature creation' }\nNew-Item -ItemType Directory -Path 'build/nested' -Force | Out-Null\nSet-Content 'build/nested/report.txt' 'done'";
    let result = p
        .supervisor
        .run_shell_with_paths(
            script,
            Some(Duration::from_secs(15)),
            NetworkMode::Isolated,
            &TurnCancellation::default(),
            &["note.txt".into(), r"build\nested\report.txt".into()],
        )
        .await
        .unwrap();
    assert_eq!(result.outcome.exit_code, Some(0), "{result:?}");
    assert_eq!(result.path_evidence.len(), 2);
    assert!(result.path_evidence.iter().all(|e| e.changed == Some(true)
        && e.before.is_none()
        && e.after.is_some()
        && e.error.is_none()));
    assert_eq!(
        fs::read_to_string(p.root.join("build/nested/report.txt"))
            .unwrap()
            .trim(),
        "done"
    );
}

#[tokio::test]
async fn nested_output_validation_checks_all_components_before_spawn() {
    if !supported() {
        return;
    }
    let p = Project::new();
    for invalid in [
        r"missing\..\..\escape",
        "missing/CON.txt",
        "missing/file:stream",
        "missing/unsafe. /out",
    ] {
        let result = p
            .supervisor
            .run_shell_with_paths(
                "Set-Content started bad",
                Some(Duration::from_secs(10)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
                &[invalid.into()],
            )
            .await;
        assert!(result.is_err(), "{invalid}");
        assert!(!p.root.join("started").exists());
        assert!(!p.root.join("missing").exists());
    }
}

/// Operator-configured Full mode: the same MXC container, with host
/// networking, reaches a loopback server; per-call escalation beyond the
/// configured mode still refuses.
#[tokio::test]
async fn full_network_mode_reaches_loopback_server() {
    // Guarded by the Full-mode probe, not the isolated one.
    let full_status = SandboxStatus::windows_for_mode(NetworkMode::Full);
    if !full_status.available {
        assert!(
            std::env::var_os("KEPIK_MXC_REQUIRED").is_none(),
            "{full_status:?}"
        );
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_stop = stop.clone();
    let server_accepted = accepted.clone();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;
        // Bounded accept loop: serves any number of connections until
        // told to stop or the 30 s self-deadline passes (panic-safe).
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !server_stop.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    server_accepted.fetch_add(1, Ordering::SeqCst);
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\nmxc-network-ok",
                    );
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    let p = Project::with_network(NetworkMode::Full);
    let run = p
        .run_with(
            &format!(
                "$c=(Invoke-WebRequest -UseBasicParsing http://127.0.0.1:{port}/).Content; if ($c -is [byte[]]) {{ [Console]::Write([Text.Encoding]::UTF8.GetString($c)) }} else {{ [Console]::Write($c) }}"
            ),
            NetworkMode::Full,
        )
        .await;
    assert_eq!(run.outcome.exit_code, Some(0), "{run:?}");
    assert!(run.stdout.contains("mxc-network-ok"), "{run:?}");

    // Downgrade: the same Full-configured project running an isolated
    // request executes isolated — the command completes normally, hits
    // its explicit refusal marker, and no connection reaches the server.
    // The positive proof needs the isolated probe on this machine; where
    // only Full qualifies, the planner must refuse the isolated request
    // as Unsupported instead (still no execution, still no connection).
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
    if SandboxStatus::windows_for_mode(NetworkMode::Isolated).available {
        // Bounded TcpClient probe (same pattern as no_host_loopback): in
        // the isolated container the connect attempt can hang on a
        // blackholed SYN, so the wait is capped and both outcomes print
        // a marker.
        let downgraded = p
            .run_with(
                &format!(
                    "$c=[Net.Sockets.TcpClient]::new(); try {{ $task=$c.ConnectAsync('127.0.0.1',{port}); if ($task.Wait(1500) -and $c.Connected) {{ [Console]::Write('unexpected-ok') }} else {{ [Console]::Write('loopback-refused') }} }} catch {{ [Console]::Write('loopback-refused') }} finally {{ $c.Dispose() }}"
                ),
                NetworkMode::Isolated,
            )
            .await;
        assert_eq!(downgraded.outcome.exit_code, Some(0), "{downgraded:?}");
        assert!(
            downgraded.stdout.contains("loopback-refused"),
            "{downgraded:?}"
        );
        assert!(
            !downgraded.stdout.contains("unexpected-ok"),
            "{downgraded:?}"
        );
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
    } else {
        let refusal = p
            .supervisor
            .run_shell(
                "Write-Output should-not-run",
                Some(Duration::from_secs(15)),
                NetworkMode::Isolated,
                &TurnCancellation::default(),
            )
            .await;
        assert!(
            matches!(&refusal, Err(error) if error.kind() == std::io::ErrorKind::Unsupported),
            "{refusal:?}"
        );
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = server.join();

    // Without the configured ceiling (isolated project), a Full request
    // is refused before anything runs.
    let isolated = Project::new();
    let refused = isolated
        .supervisor
        .run_shell(
            "Write-Output should-not-run",
            Some(Duration::from_secs(15)),
            NetworkMode::Full,
            &TurnCancellation::default(),
        )
        .await;
    assert!(refused.is_err(), "{refused:?}");
}

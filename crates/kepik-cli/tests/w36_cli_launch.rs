//! W36: `kern launch` — single-command spawner for daemon + TUI.
//!
//! All child-process tests use tiny fake daemon/TUI shell scripts in temp
//! directories. Only ordinary loopback listeners inside the test process are
//! used; no external network, no `~/.kern`, no API keys.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(args)
        .env_remove("KEPIK_API_KEY")
        .env_remove("KEPIK_APPROVAL_TIMEOUT_S")
        .env_remove("KEPIK_HOME")
        .output()
        .expect("run kepik-cli")
}

/// Capture without pipes, so an orphaned fake child cannot hide launcher exit.
fn bounded_launch_output(command: &mut Command, dir: &Path) -> Output {
    let stdout = dir.join("launch.stdout");
    let stderr = dir.join("launch.stderr");
    let mut child = command
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .expect("start kepik-cli");
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll kepik-cli") {
            break status;
        }
        if Instant::now() >= deadline {
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            panic!("kepik-cli did not return within the 20-second acceptance deadline");
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    Output {
        status,
        stdout: fs::read(stdout).unwrap(),
        stderr: fs::read(stderr).unwrap(),
    }
}

/// A self-contained fake daemon: writes its PID + endpoint to marker files,
/// then execs a tiny Python loopback listener written next to it. `exec`
/// preserves the PID so the launcher owns and can reap the listener.
fn write_fake_daemon(dir: &Path) -> PathBuf {
    let listener = dir.join("fake-daemon-listener.py");
    fs::write(
        &listener,
        r#"
import os
import signal
import socket
import time

interrupt_marker = os.environ.get("FAKE_DAEMON_INTERRUPT_MARKER")
if interrupt_marker:
    def on_interrupt(_signum, _frame):
        with open(interrupt_marker, "w") as handle:
            handle.write("interrupted\n")
        if os.environ.get("FAKE_DAEMON_STUBBORN") != "1":
            raise SystemExit(0)

    # Install the handler before listening, so readiness also proves it is armed.
    signal.signal(signal.SIGINT, on_interrupt)
# The interrupt fixtures self-expire only after the launch acceptance deadline.
orphan_deadline = time.monotonic() + 40

port = int(os.environ["KEPIK_DAEMON_BIND"].rsplit(":", 1)[1])
server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", port))
# Optional proof that the listener really took the port, so a test can tell
# "the daemon was reaped" apart from "the daemon never bound in the first
# place". Written after bind but before listen: the launcher only treats the
# daemon as ready once a connection succeeds, which requires listen(), so the
# marker is always present by the time the launcher reports the daemon ready.
bound_marker = os.environ.get("FAKE_DAEMON_BOUND_MARKER")
if bound_marker:
    with open(bound_marker, "w") as handle:
        handle.write("bound\n")
server.listen()
server.settimeout(0.1)
while not interrupt_marker or time.monotonic() < orphan_deadline:
    try:
        conn, _ = server.accept()
    except socket.timeout:
        continue
    conn.close()
"#,
    )
    .unwrap();
    let script = dir.join("fake-daemon.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
printf '%s\n' "$$" > "$FAKE_DAEMON_MARKER"
printf '%s\n' "KEPIK_DAEMON_BIND=$KEPIK_DAEMON_BIND" > "$FAKE_ENDPOINT_FILE"
exec python3 "$FAKE_DAEMON_LISTENER"
"#,
    )
    .unwrap();
    make_executable(&script);
    script
}

/// A fake TUI that records the endpoint and exits successfully.
fn write_fake_tui(dir: &Path) -> PathBuf {
    let script = dir.join("fake-tui.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
printf '%s\\n' "$KEPIK_DAEMON_ENDPOINT" > "$FAKE_TUI_LOG"
exit 0
"#,
    )
    .unwrap();
    make_executable(&script);
    script
}

fn make_executable(path: &Path) {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }
}

/// A loopback port that was free a moment ago.
///
/// Binding to `:0` and dropping the listener is a TOCTOU: between the drop and
/// the launcher's own bind, a sibling test running in parallel can take the
/// same port. That produced a real flake — `early_daemon_crash_fails_closed`
/// failed with "loopback address 127.0.0.1:40023 is already in use" under a
/// loaded workspace run, and passed alone.
///
/// The race cannot be closed from here (the launcher must bind the port
/// itself), so callers that preflight a bind retry through
/// [`launch_retrying_port_collision`] instead of treating a collision as the
/// behaviour under test.
fn find_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// True when the launcher refused because the port was taken between
/// [`find_port`] and its own bind — an environment race, not a launch defect.
fn port_collision(stderr: &str) -> bool {
    stderr.contains("is already in use") && stderr.contains("choose a free loopback address")
}

/// Run a launch against a fresh loopback port, retrying ONLY on a port
/// collision, and return the bind string the assertions need.
///
/// Every test here preflights a bind, so every one of them is exposed to the
/// same TOCTOU. Patching the single test that happened to fail would leave the
/// race in the other five. The closure builds and runs the command for a given
/// bind, so sites using `bounded_launch_output` and sites using `.output()`
/// share one retry policy.
///
/// A collision is retried, never asserted around: treating it as the behaviour
/// under test would let a real launch defect hide behind an environment race.
/// After the bound, the last output is returned so a persistent collision fails
/// loudly with the launcher's own message.
fn launch_on_free_port(
    run: impl Fn(&str) -> std::process::Output,
) -> (String, std::process::Output) {
    const ATTEMPTS: usize = 5;
    for attempt in 1..=ATTEMPTS {
        let bind = format!("127.0.0.1:{}", find_port());
        let output = run(&bind);
        if !port_collision(&String::from_utf8_lossy(&output.stderr)) || attempt == ATTEMPTS {
            return (bind, output);
        }
    }
    unreachable!("the last attempt always returns")
}

/// True while `pid` is still a live process (`kill -0`), the same ownership
/// probe the existing launch test uses.
fn process_alive(pid: i32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .expect("probe fake daemon PID with kill -0")
        .success()
}

/// Read the PID the fake daemon recorded, failing with the launcher's stderr so
/// a daemon that never started is not mistaken for a reaped one.
fn read_pid(marker: &Path, stderr: &str) -> i32 {
    fs::read_to_string(marker)
        .unwrap_or_else(|error| panic!("daemon never started: {error}; stderr={stderr}"))
        .trim()
        .parse()
        .unwrap()
}

/// Bounded proof that the launcher did not orphan its daemon: the recorded PID
/// must be gone AND its loopback port must accept a fresh bind.
fn assert_daemon_reaped(daemon_pid: i32, bind: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let alive = process_alive(daemon_pid);
        let port_free = std::net::TcpListener::bind(bind).is_ok();
        if !alive && port_free {
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "daemon was orphaned after launch returned (pid={daemon_pid} alive={alive}, \
                 port_free={port_free}, bind={bind})"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Sibling of `write_fake_tui` that records the endpoint, proves the daemon was
/// really listening at that moment, and then exits with a chosen non-zero
/// status, so a TUI *failure* is distinguishable from a TUI that could not be
/// spawned at all.
fn write_fake_tui_exiting(dir: &Path, code: i32) -> PathBuf {
    let script = dir.join(format!("fake-tui-exit-{code}.sh"));
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
printf '%s\n' "$KEPIK_DAEMON_ENDPOINT" > "$FAKE_TUI_LOG"
port=${{KEPIK_DAEMON_ENDPOINT##*:}}
if python3 -c "import socket,sys; socket.create_connection(('127.0.0.1', int(sys.argv[1])), 1).close()" "$port" 2>/dev/null; then
  printf 'connected\n' > "$FAKE_TUI_CONNECT"
else
  printf 'refused\n' > "$FAKE_TUI_CONNECT"
fi
exit {code}
"#
        ),
    )
    .unwrap();
    make_executable(&script);
    script
}

#[test]
fn launch_help_describes_the_operator_network_opt_in() {
    let output = cli(&["launch", "--help"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("network-isolated unless KEPIK_EXEC_NET=full"),
        "launch --help must describe the operator network opt-in:\n{stdout}"
    );
    let flattened = stdout.split_whitespace().collect::<Vec<_>>().join(" ");
    for rule in [
        "--machine with KEPIK_EXEC_ROOT=machine extends MXC file access when isolated",
        "Adding KEPIK_EXEC_NET=full runs commands directly",
        "including private files",
    ] {
        assert!(flattened.contains(rule), "missing {rule:?} in {stdout}");
    }
    assert!(
        !flattened.contains("exec and network stay refused"),
        "launch --help must not claim exec/network are refused:\n{stdout}"
    );
}

#[test]
fn dry_run_validates_and_prints_redacted_plan_without_mutating_disk_or_leaking_api_key() {
    let root = tempdir().unwrap();
    let workspace = root.path().join("disposable");
    fs::create_dir(&workspace).unwrap();
    let marker = root.path().join("marker");
    assert!(!marker.exists());

    let output = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args([
            "launch",
            "--dry-run",
            "--staged",
            workspace.to_str().unwrap(),
            "--bind",
            "127.0.0.1:8792",
        ])
        .env("KEPIK_API_KEY", "super-secret-w36")
        .env_remove("KEPIK_HOME")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("KEPIK_DAEMON_BIND=127.0.0.1:8792"));
    assert!(stdout.contains("KEPIK_DAEMON_ENDPOINT=ws://127.0.0.1:8792"));
    assert!(stdout.contains("KEPIK_EFFECTS_WORKSPACE="));
    assert!(
        !stdout.contains("super-secret-w36"),
        "dry-run must never print the API key"
    );
    assert!(
        !marker.exists(),
        "dry-run must not create the launch plan marker"
    );
}

#[test]
fn default_launch_plan_is_the_project_posture_in_the_launched_directory() {
    let root = tempdir().unwrap();
    let plan = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_kepik"))
            .args(args)
            .current_dir(root.path())
            .env_remove("KEPIK_API_KEY")
            .env_remove("KEPIK_HOME")
            .output()
            .unwrap()
    };
    let output = plan(&["launch", "--dry-run", "--bind", "127.0.0.1:8793"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("KEPIK_EFFECTS=project"), "{stdout}");
    assert!(stdout.contains("project workspace:"), "{stdout}");
    assert!(!stdout.contains("KEPIK_EFFECTS_WORKSPACE="), "{stdout}");

    // `--read-only` remains the explicit no-effects opt-out.
    let read_only = plan(&[
        "launch",
        "--dry-run",
        "--read-only",
        "--bind",
        "127.0.0.1:8794",
    ]);
    assert!(read_only.status.success(), "{read_only:?}");
    assert!(
        String::from_utf8_lossy(&read_only.stdout).contains("KEPIK_EFFECTS=off"),
        "{}",
        String::from_utf8_lossy(&read_only.stdout)
    );

    // Two postures at once are refused before any child starts.
    let conflict = plan(&["launch", "--dry-run", "--project", "--read-only"]);
    assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");
}

#[test]
fn invalid_workspaces_and_non_loopback_bind_fail_closed_before_spawning() {
    let root = tempdir().unwrap();

    // A daemon that would leave a marker if it were ever spawned: a failed
    // validation must happen strictly before any child process starts.
    let marker = root.path().join("spawned-marker");
    let marker_daemon = root.path().join("marker-daemon.sh");
    fs::write(
        &marker_daemon,
        "#!/bin/sh\ntouch \"$FAKE_SPAWN_MARKER\"\nexit 0\n",
    )
    .unwrap();
    make_executable(&marker_daemon);

    let home = std::env::var("HOME").unwrap();
    let home_result = cli(&["launch", "--dry-run", "--staged", &home]);
    assert_eq!(home_result.status.code(), Some(2));

    let legacy = root.path().join(".kern");
    fs::create_dir_all(&legacy).unwrap();
    let legacy_result = cli(&["launch", "--dry-run", "--staged", legacy.to_str().unwrap()]);
    assert_eq!(legacy_result.status.code(), Some(2));

    let relative_result = cli(&["launch", "--dry-run", "--staged", "relative"]);
    assert_eq!(relative_result.status.code(), Some(2));

    let nonempty = root.path().join("nonempty");
    fs::create_dir_all(nonempty.join("file")).unwrap();
    let nonempty_result = cli(&[
        "launch",
        "--dry-run",
        "--staged",
        nonempty.to_str().unwrap(),
    ]);
    assert_eq!(nonempty_result.status.code(), Some(2));

    let non_loopback = cli(&["launch", "--dry-run", "--bind", "192.168.1.10:8791"]);
    assert_eq!(non_loopback.status.code(), Some(2));

    // A real (non-dry-run) launch with a refused bind must not spawn the
    // daemon at all.
    let refused_bind = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args([
            "launch",
            "--daemon-bin",
            marker_daemon.to_str().unwrap(),
            "--bind",
            "0.0.0.0:8791",
        ])
        .env("FAKE_SPAWN_MARKER", &marker)
        .env_remove("KEPIK_API_KEY")
        .env_remove("KEPIK_HOME")
        .output()
        .unwrap();
    assert_eq!(refused_bind.status.code(), Some(2));
    assert!(!marker.exists(), "a refused bind must not spawn the daemon");

    for output in [
        &home_result,
        &legacy_result,
        &relative_result,
        &nonempty_result,
        &non_loopback,
    ] {
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("KEPIK_DAEMON_BIND="),
            "failed validation must not print a launch plan"
        );
    }
}

#[test]
fn launch_argument_errors_are_usage_errors_and_never_start_a_process() {
    let root = tempdir().unwrap();
    let workspace = root.path().join("disposable");
    fs::create_dir(&workspace).unwrap();
    let workspace = workspace.to_str().unwrap();

    // Two effect postures at once.
    assert_eq!(
        cli(&["launch", "--staged", workspace, "--read-only"])
            .status
            .code(),
        Some(2)
    );
    // A duplicated option is ambiguous and must not be silently last-wins.
    assert_eq!(
        cli(&["launch", "--dry-run", "--dry-run"]).status.code(),
        Some(2)
    );
    // An unknown option is a usage error, not a path.
    assert_eq!(cli(&["launch", "--effects", "on"]).status.code(), Some(2));
    // A non-loopback bind and a zero port are refused.
    assert_eq!(
        cli(&["launch", "--dry-run", "--bind", "10.0.0.1:8791"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        cli(&["launch", "--dry-run", "--bind", "127.0.0.1:0"])
            .status
            .code(),
        Some(2)
    );
    // The IPv6 loopback form is accepted.
    let ipv6 = cli(&["launch", "--dry-run", "--bind", "[::1]:8791"]);
    assert_eq!(ipv6.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&ipv6.stdout).contains("KEPIK_DAEMON_BIND=[::1]:8791"));
}

#[test]
fn one_command_launches_daemon_then_tui_and_reaps_the_daemon() {
    let root = tempdir().unwrap();
    let workspace = root.path().join("disposable");
    fs::create_dir(&workspace).unwrap();

    let fake_daemon = write_fake_daemon(root.path());
    let fake_tui = write_fake_tui(root.path());

    let daemon_marker = root.path().join("daemon-marker");
    let endpoint_file = root.path().join("endpoint-file");
    let tui_log = root.path().join("tui-log");
    let listener = root.path().join("fake-daemon-listener.py");
    let interrupt_marker = root.path().join("daemon-interrupted");

    let (bind, output) = launch_on_free_port(|bind| {
        Command::new(env!("CARGO_BIN_EXE_kepik"))
            .args([
                "launch",
                "--staged",
                workspace.to_str().unwrap(),
                "--daemon-bin",
                fake_daemon.to_str().unwrap(),
                "--tui-bin",
                fake_tui.to_str().unwrap(),
                "--bind",
                bind,
            ])
            .env("FAKE_DAEMON_MARKER", &daemon_marker)
            .env("FAKE_ENDPOINT_FILE", &endpoint_file)
            .env("FAKE_DAEMON_LISTENER", &listener)
            .env("FAKE_DAEMON_INTERRUPT_MARKER", &interrupt_marker)
            .env("FAKE_TUI_LOG", &tui_log)
            .env_remove("KEPIK_API_KEY")
            .env_remove("KEPIK_HOME")
            .output()
            .unwrap()
    });

    assert!(
        output.status.success(),
        "launch should succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let daemon_pid: i32 = fs::read_to_string(&daemon_marker)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let endpoint_line = fs::read_to_string(&endpoint_file).unwrap();
    assert!(
        endpoint_line.contains(&bind),
        "fake daemon must log the bind: {endpoint_line}"
    );
    let tui_line = fs::read_to_string(&tui_log).unwrap();
    assert!(
        tui_line.contains(&format!("ws://{bind}")),
        "TUI must receive the endpoint: {tui_line}"
    );

    // The daemon must be reaped, not orphaned: both its PID must be gone and
    // its loopback port must be free for a fresh bind.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let alive = Command::new("kill")
            .args(["-0", &daemon_pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        let port_free = std::net::TcpListener::bind(bind.as_str()).is_ok();
        if !alive && port_free {
            break;
        }
        if Instant::now() > deadline {
            panic!("fake daemon was not reaped after launch returned (alive={alive}, port_free={port_free})");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !interrupt_marker.exists(),
        "staged cleanup must not send SIGINT"
    );
}

#[cfg(unix)]
fn assert_successful_launch_cleanup(read_only: bool, stubborn: bool) {
    let root = tempdir().unwrap();
    let fake_daemon = write_fake_daemon(root.path());
    let fake_tui = write_fake_tui(root.path());
    let daemon_marker = root.path().join("daemon-pid");
    let interrupt_marker = root.path().join("daemon-interrupted");
    let (bind, output) = launch_on_free_port(|bind| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kepik"));
        command.arg("launch");
        if read_only {
            command.arg("--read-only");
        }
        command
            .args(["--daemon-bin"])
            .arg(&fake_daemon)
            .args(["--tui-bin"])
            .arg(&fake_tui)
            .args(["--bind", bind])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("KEPIK_HOME", root.path().join("state"))
            .env("FAKE_DAEMON_MARKER", &daemon_marker)
            .env("FAKE_ENDPOINT_FILE", root.path().join("endpoint"))
            .env(
                "FAKE_DAEMON_LISTENER",
                root.path().join("fake-daemon-listener.py"),
            )
            .env("FAKE_DAEMON_INTERRUPT_MARKER", &interrupt_marker)
            .env("FAKE_DAEMON_STUBBORN", if stubborn { "1" } else { "0" })
            .env("FAKE_TUI_LOG", root.path().join("tui-log"));
        bounded_launch_output(&mut command, root.path())
    });
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_daemon_reaped(read_pid(&daemon_marker, &stderr), &bind);
    assert!(output.status.success(), "launch failed: {stderr}");
    if read_only {
        assert_eq!(
            fs::read_to_string(interrupt_marker).unwrap(),
            "interrupted\n"
        );
    } else {
        assert!(
            !interrupt_marker.exists(),
            "implicit launch must not send SIGINT"
        );
    }
}

#[cfg(unix)]
#[test]
fn successful_explicit_read_only_launch_interrupts_and_reaps_the_daemon() {
    assert_successful_launch_cleanup(true, false);
}

#[cfg(unix)]
#[test]
fn successful_read_only_launch_force_reaps_a_daemon_that_does_not_exit_on_interrupt() {
    // The handler records SIGINT but does not exit. The fixture cannot
    // self-expire before the bounded launcher assertion returns.
    assert_successful_launch_cleanup(true, true);
}

#[cfg(unix)]
#[test]
fn successful_implicit_launch_reaps_without_interrupting_the_daemon() {
    assert_successful_launch_cleanup(false, false);
}

#[test]
fn port_collision_recognizes_the_observed_launcher_refusal() {
    // The exact stderr observed when the flake fired. If the launcher's wording
    // changes, the retry silently stops working and the flake returns, so pin
    // the real message rather than a paraphrase.
    let observed = "kepik: cannot launch: loopback address 127.0.0.1:40023 is already in use; choose a free loopback address with --bind";
    assert!(port_collision(observed));
    // A genuine early-crash refusal must NOT be mistaken for a collision, or
    // the retry would mask the behaviour this suite exists to prove.
    assert!(!port_collision(
        "kepik: daemon exited before becoming ready (exit status: 7)"
    ));
    assert!(!port_collision(""));
}

#[test]
fn early_daemon_crash_fails_closed_and_never_launches_tui() {
    let root = tempdir().unwrap();
    let workspace = root.path().join("disposable");
    fs::create_dir(&workspace).unwrap();

    let crashing = root.path().join("crashing-daemon.sh");
    fs::write(&crashing, "#!/bin/sh\necho 'config exploded' >&2\nexit 7\n").unwrap();
    make_executable(&crashing);

    let fake_tui = write_fake_tui(root.path());
    let tui_log = root.path().join("tui-must-not-run");
    // The launcher preflights the bind before spawning, so this test needs a
    // free loopback port rather than a fixed one. A sibling test can steal the
    // port between find_port and the launcher's bind; that is an environment
    // race, not the behaviour under test, so retry on a collision.
    let (_bind, output) = launch_on_free_port(|bind| {
        Command::new(env!("CARGO_BIN_EXE_kepik"))
            .args([
                "launch",
                "--read-only",
                "--daemon-bin",
                crashing.to_str().unwrap(),
                "--tui-bin",
                fake_tui.to_str().unwrap(),
                "--bind",
                bind,
            ])
            .env("FAKE_TUI_LOG", &tui_log)
            .env_remove("KEPIK_API_KEY")
            .env_remove("KEPIK_HOME")
            .output()
            .unwrap()
    });

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("daemon exited before becoming ready (exit status: 7)"),
        "early daemon failure must surface its exit status: {stderr}"
    );
    assert!(
        stderr.contains("config exploded"),
        "early daemon failure must surface daemon stderr: {stderr}"
    );
    assert!(
        !tui_log.exists(),
        "TUI must never launch after an early daemon crash"
    );
}

#[test]
fn never_ready_daemon_reports_timeout_and_is_reaped_without_starting_tui() {
    let root = tempdir().unwrap();
    let never_ready = root.path().join("never-ready.sh");
    // Self-expires even on test failure, but only after the launcher deadline
    // and the reap assertion. exec keeps the marker PID as the owned child.
    fs::write(
        &never_ready,
        r#"#!/bin/sh
printf '%s\n' "$$" > "$FAKE_DAEMON_MARKER"
printf '%s\n' 'still waiting for initialization' "config location: $FAKE_CONFIG" >&2
exec /bin/sleep 40
"#,
    )
    .unwrap();
    make_executable(&never_ready);

    let fake_tui = write_fake_tui(root.path());
    let tui_log = root.path().join("tui-must-not-run");
    let daemon_marker = root.path().join("daemon-marker");
    let (bind, output) = launch_on_free_port(|bind| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kepik"));
        command
            .args([
                "launch",
                "--read-only",
                "--daemon-bin",
                never_ready.to_str().unwrap(),
                "--tui-bin",
                fake_tui.to_str().unwrap(),
                "--bind",
                bind,
            ])
            .env_clear()
            .env("KEPIK_HOME", root.path().join("state"))
            .env("FAKE_DAEMON_MARKER", &daemon_marker)
            .env("FAKE_TUI_LOG", &tui_log)
            .env("FAKE_CONFIG", root.path().join("w36 private config"));
        bounded_launch_output(&mut command, root.path())
    });
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr={stderr}");
    assert!(
        stderr.contains("before the startup timeout") && stderr.contains(&bind),
        "timeout must identify the failed bind: {stderr}"
    );
    assert!(
        stderr.contains("still waiting for initialization"),
        "timeout must surface a daemon diagnostic: {stderr}"
    );
    assert!(
        !stderr.contains("w36 private config"),
        "timeout must not echo the daemon's raw config location"
    );
    assert!(!tui_log.exists(), "TUI must not start on daemon timeout");
    assert_daemon_reaped(read_pid(&daemon_marker, &stderr), &bind);
}

/// Ordinary startup reliability: when a normal listener already holds the
/// selected loopback address, the launcher reports it before either child
/// starts, and dry-run still prints its plan without probing or spawning.
///
/// The preflight is a plain exclusive bind, not child identity verification:
/// it cannot eliminate the bind race after the probe is released.
#[test]
fn occupied_loopback_port_fails_closed_before_any_child_and_dry_run_still_prints_a_plan() {
    let root = tempdir().unwrap();

    // A normal, plain listener (no SO_REUSEPORT) occupies the selected port.
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = occupied.local_addr().unwrap().to_string();

    // Either child would leave this marker if it were ever started.
    let marker = root.path().join("child-started-marker");
    let child_script = root.path().join("marker-child.sh");
    fs::write(
        &child_script,
        "#!/bin/sh\ntouch \"$FAKE_SPAWN_MARKER\"\nexit 0\n",
    )
    .unwrap();
    make_executable(&child_script);

    let output = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args([
            "launch",
            "--read-only",
            "--daemon-bin",
            child_script.to_str().unwrap(),
            "--tui-bin",
            child_script.to_str().unwrap(),
            "--bind",
            &bind,
        ])
        .env("FAKE_SPAWN_MARKER", &marker)
        .env_remove("KEPIK_API_KEY")
        .env_remove("KEPIK_HOME")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&bind),
        "the error must name the occupied loopback address: {stderr}"
    );
    assert!(
        stderr.contains("already in use"),
        "the error must explain the failure: {stderr}"
    );
    assert!(
        stderr.contains("--bind"),
        "the error must be actionable: {stderr}"
    );
    assert!(
        !marker.exists(),
        "no child may start when the loopback port is occupied"
    );
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("KEPIK_DAEMON_BIND="),
        "a failed preflight must not print a launch plan"
    );

    // Dry-run stays side-effect free: the occupied address still yields a plan
    // and starts nothing.
    let dry_run = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args([
            "launch",
            "--dry-run",
            "--read-only",
            "--daemon-bin",
            child_script.to_str().unwrap(),
            "--tui-bin",
            child_script.to_str().unwrap(),
            "--bind",
            &bind,
        ])
        .env("FAKE_SPAWN_MARKER", &marker)
        .env_remove("KEPIK_API_KEY")
        .env_remove("KEPIK_HOME")
        .output()
        .unwrap();

    assert!(
        dry_run.status.success(),
        "dry-run must not probe the occupied port: stderr={}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let plan = String::from_utf8_lossy(&dry_run.stdout);
    assert!(
        plan.contains(&format!("KEPIK_DAEMON_BIND={bind}")),
        "dry-run must still print its plan: {plan}"
    );
    assert!(!marker.exists(), "dry-run must not start a child");

    drop(occupied);
}

/// A launch whose `--tui-bin` cannot be executed: the CLI's captured output,
/// the daemon's PID marker, the proof that the daemon took the port, and the
/// bind address, so both the cleanup and the reporting assertions can be made
/// against one hermetic run.
struct UnspawnableTuiRun {
    output: Output,
    daemon_marker: PathBuf,
    bound_marker: PathBuf,
    missing_tui: PathBuf,
    bind: String,
}

fn run_launch_with_unspawnable_tui(root: &Path) -> UnspawnableTuiRun {
    let fake_daemon = write_fake_daemon(root);
    let daemon_marker = root.join("daemon-marker");
    let endpoint_file = root.join("endpoint-file");
    let listener = root.join("fake-daemon-listener.py");
    // Proves the daemon really owned the port, so "port free" in the cleanup
    // assertion is a real signal rather than a daemon that never bound.
    let bound_marker = root.join("daemon-bound-marker");
    // A path that cannot be executed: the TUI spawn itself fails.
    let missing_tui = root.join("no-such-tui-binary");

    let (bind, output) = launch_on_free_port(|bind| {
        Command::new(env!("CARGO_BIN_EXE_kepik"))
            .args([
                "launch",
                "--read-only",
                "--daemon-bin",
                fake_daemon.to_str().unwrap(),
                "--tui-bin",
                missing_tui.to_str().unwrap(),
                "--bind",
                bind,
            ])
            .env("FAKE_DAEMON_MARKER", &daemon_marker)
            .env("FAKE_ENDPOINT_FILE", &endpoint_file)
            .env("FAKE_DAEMON_LISTENER", &listener)
            .env("FAKE_DAEMON_BOUND_MARKER", &bound_marker)
            .env_remove("KEPIK_API_KEY")
            .env_remove("KEPIK_HOME")
            .output()
            .unwrap()
    });

    UnspawnableTuiRun {
        output,
        daemon_marker,
        bound_marker,
        missing_tui,
        bind,
    }
}

/// When the TUI binary cannot even be spawned, the daemon the launcher started
/// must still be reaped: a daemon that outlives its client keeps a loopback
/// listener bound. The launch must fail, never report success.
#[test]
fn tui_spawn_failure_reaps_the_daemon() {
    let root = tempdir().unwrap();
    let run = run_launch_with_unspawnable_tui(root.path());
    let stderr = String::from_utf8_lossy(&run.output.stderr);

    assert_eq!(
        run.output.status.code(),
        Some(1),
        "a TUI spawn failure must be a launch error, not success: stdout={} stderr={stderr}",
        String::from_utf8_lossy(&run.output.stdout)
    );

    // The daemon really did start and take the port (otherwise cleanup is
    // vacuous).
    assert!(
        run.bound_marker.exists(),
        "the daemon must have bound {} before the TUI spawn failed; stderr={stderr}",
        run.bind
    );
    let daemon_pid = read_pid(&run.daemon_marker, &stderr);
    assert_daemon_reaped(daemon_pid, &run.bind);
}

/// The terminal error must be reported accurately: a TUI that could not be
/// spawned is named, exactly as the daemon and non-zero-exit paths name their
/// child, so the user can tell *which* run failed.
#[test]
fn tui_spawn_failure_reports_the_tui_binary_it_could_not_start() {
    let root = tempdir().unwrap();
    let run = run_launch_with_unspawnable_tui(root.path());
    let stderr = String::from_utf8_lossy(&run.output.stderr);

    assert_eq!(run.output.status.code(), Some(1), "stderr={stderr}");
    // The `kepik:` line is the terminal error; the earlier "starting
    // kepik-tui" progress line must not stand in for it.
    let error_line = stderr
        .lines()
        .find(|line| line.starts_with("kepik:"))
        .unwrap_or_else(|| panic!("the launcher must report the failure on stderr: {stderr}"));
    assert!(
        error_line.contains(run.missing_tui.to_str().unwrap()) || error_line.contains("kepik-tui"),
        "the TUI spawn failure must name the TUI binary that could not start, \
         not report a bare OS error: {error_line}"
    );
}

/// A TUI that exits non-zero is a launch failure: the launcher must report the
/// TUI's status accurately and still reap the daemon it owns.
#[test]
fn non_zero_tui_exit_is_reported_accurately_and_reaps_the_daemon() {
    let root = tempdir().unwrap();
    let fake_daemon = write_fake_daemon(root.path());
    let failing_tui = write_fake_tui_exiting(root.path(), 3);
    let daemon_marker = root.path().join("daemon-marker");
    let endpoint_file = root.path().join("endpoint-file");
    let tui_log = root.path().join("tui-log");
    let listener = root.path().join("fake-daemon-listener.py");
    let bound_marker = root.path().join("daemon-bound-marker");
    let tui_connect = root.path().join("tui-connect-log");
    let interrupt_marker = root.path().join("daemon-interrupted");

    let (bind, output) = launch_on_free_port(|bind| {
        Command::new(env!("CARGO_BIN_EXE_kepik"))
            .args([
                "launch",
                "--read-only",
                "--daemon-bin",
                fake_daemon.to_str().unwrap(),
                "--tui-bin",
                failing_tui.to_str().unwrap(),
                "--bind",
                bind,
            ])
            .env("FAKE_DAEMON_MARKER", &daemon_marker)
            .env("FAKE_ENDPOINT_FILE", &endpoint_file)
            .env("FAKE_DAEMON_LISTENER", &listener)
            .env("FAKE_DAEMON_BOUND_MARKER", &bound_marker)
            .env("FAKE_DAEMON_INTERRUPT_MARKER", &interrupt_marker)
            .env("FAKE_TUI_LOG", &tui_log)
            .env("FAKE_TUI_CONNECT", &tui_connect)
            .env_remove("KEPIK_API_KEY")
            .env_remove("KEPIK_HOME")
            .output()
            .unwrap()
    });

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a non-zero TUI exit must fail the launch: stdout={} stderr={stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr.contains("kepik-tui exited with exit status: 3"),
        "the reported error must name the TUI and its exit status: {stderr}"
    );

    // The TUI really ran and received the daemon endpoint before exiting.
    let tui_line = fs::read_to_string(&tui_log).unwrap();
    assert!(
        tui_line.contains(&format!("ws://{bind}")),
        "TUI must receive the endpoint: {tui_line}"
    );

    // The daemon was genuinely serving while the TUI ran, so the free-port
    // check below is a real cleanup signal and not a daemon that never bound.
    let connect = fs::read_to_string(&tui_connect).unwrap_or_default();
    assert_eq!(
        connect.trim(),
        "connected",
        "the daemon must have been listening on {bind} while the TUI ran"
    );
    assert!(
        bound_marker.exists(),
        "the daemon must have bound {bind} before the TUI exited; stderr={stderr}"
    );
    let daemon_pid = read_pid(&daemon_marker, &stderr);
    assert_daemon_reaped(daemon_pid, &bind);
    assert!(
        !interrupt_marker.exists(),
        "failed TUI cleanup must not send SIGINT"
    );
}

#[test]
fn bare_kepik_invokes_launch_directly_and_supports_implicit_launch_flags() {
    let root = tempdir().unwrap();

    // 1. Implicit launch flags without the `launch` subcommand match `kepik launch`.
    let implicit_dry_run = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(["--dry-run", "--bind", "127.0.0.1:8795"])
        .current_dir(root.path())
        .env_remove("KEPIK_API_KEY")
        .env_remove("KEPIK_HOME")
        .output()
        .unwrap();
    assert!(implicit_dry_run.status.success(), "{implicit_dry_run:?}");
    let stdout = String::from_utf8_lossy(&implicit_dry_run.stdout);
    assert!(stdout.contains("KEPIK_EFFECTS=project"), "{stdout}");
    assert!(
        stdout.contains("KEPIK_DAEMON_BIND=127.0.0.1:8795"),
        "{stdout}"
    );

    // 2. Bare `kepik` with zero arguments enters the launch path (default bind 127.0.0.1:8791)
    //    instead of failing with a usage error.
    let _hold_default_port = std::net::TcpListener::bind("127.0.0.1:8791").ok();
    let bare = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .current_dir(root.path())
        .env_remove("KEPIK_API_KEY")
        .env_remove("KEPIK_HOME")
        .output()
        .unwrap();
    assert_eq!(bare.status.code(), Some(1), "{bare:?}");
    let bare_stderr = String::from_utf8_lossy(&bare.stderr);
    assert!(
        bare_stderr.contains("cannot launch: loopback address 127.0.0.1:8791 is already in use"),
        "bare kepik must invoke launch directly: {bare_stderr}"
    );
}

#[test]
fn launch_falls_back_to_read_only_when_cwd_contains_kepik_home() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".kepik");
    let output = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .current_dir(home.path())
        .args(["launch", "--dry-run", "--bind", "127.0.0.1:8796"])
        .env("KEPIK_HOME", &state)
        .env_remove("KEPIK_EFFECTS")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("KEPIK_EFFECTS=off"), "{stdout}");
    assert!(stdout.contains("KEPIK_READ_ONLY_SLICE=0"), "{stdout}");
    assert!(!stdout.contains("project workspace:"), "{stdout}");
    assert!(
        stderr.contains("starting in read-only mode"),
        "expected fallback notice on stderr, got: {stderr}"
    );
}

use kepik_daemon::{Daemon, DaemonConfig};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_kepik-daemon");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Printed after the startup banner. The SIGINT handler is armed before both
/// lines, so waiting for this marker avoids racing handler installation.
const SIGNAL_READY: &str = "kepik-daemon shutdown signal handler: installed";
/// Printed by the serve loop after the listener is bound.
const SERVE_READY: &str = "kepik-daemon effects posture:";

struct DaemonChild {
    child: Child,
    _home: tempfile::TempDir,
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_daemon(exec_net: Option<&str>, mcp_stdio: Option<&str>) -> DaemonChild {
    let home = tempfile::tempdir().expect("temporary daemon home");
    // Cross-compiled tests have a build-host path embedded by Cargo.
    // Run the paired executable from the test bundle on native Windows.
    let mut command = if cfg!(windows) && !std::path::Path::new(BIN).is_absolute() {
        Command::new(
            std::env::current_exe()
                .unwrap()
                .with_file_name("kepik-daemon.exe"),
        )
    } else {
        Command::new(BIN)
    };
    command
        .env_clear()
        .env("HOME", home.path())
        .env("KEPIK_HOME", home.path().join("state"))
        .env("KEPIK_DAEMON_BIND", "127.0.0.1:0")
        .env_remove("KEPIK_BWRAP")
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        // Windows desktop daemons shut down when their owner's pipe closes.
        let workspace = home.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        command
            .current_dir(workspace)
            .env("KEPIK_DESKTOP_PIPE", "1")
            .env("KEPIK_EFFECTS", "project")
            .env("KEPIK_READ_ONLY_SLICE", "0")
            .env("KEPIK_BASE_URL", "http://127.0.0.1:1/v1")
            .stdin(Stdio::piped());
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
    }
    if let Some(value) = exec_net {
        command.env("KEPIK_EXEC_NET", value);
    } else {
        command.env_remove("KEPIK_EXEC_NET");
    }
    if let Some(value) = mcp_stdio {
        command.env("KEPIK_MCP_STDIO", value);
    } else {
        command.env_remove("KEPIK_MCP_STDIO");
    }
    let child = command.spawn().expect("spawn kepik-daemon");
    DaemonChild { child, _home: home }
}

/// Collects startup diagnostics and returns only once the daemon has given
/// explicit evidence that it is both armed for SIGINT (`SIGNAL_READY`) and
/// serving (`SERVE_READY`). Log lines are evidence, never a barrier by
/// accident: an interrupt sent after this returns is guaranteed to reach the
/// graceful shutdown path.
fn wait_for_ready(child: &mut Child) -> Vec<String> {
    let stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let mut lines: Vec<String> = Vec::new();
    loop {
        let signal_ready = lines.iter().any(|line| line.contains(SIGNAL_READY));
        let serve_ready = lines.iter().any(|line| line.contains(SERVE_READY));
        if signal_ready && serve_ready {
            return lines;
        }
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => lines.push(line),
            Err(error) => panic!(
                "daemon did not reach readiness ({error:?}); stderr: {}",
                lines.join("\n")
            ),
        }
    }
}

fn interrupt_and_wait(child: &mut Child) -> std::process::ExitStatus {
    #[cfg(windows)]
    drop(child.stdin.take().expect("desktop lifetime pipe"));
    #[cfg(not(windows))]
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("send SIGINT to daemon");
    #[cfg(not(windows))]
    assert!(status.success(), "could not send SIGINT to daemon");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().expect("poll daemon") {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not stop after SIGINT"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Kernel-level readiness evidence for the owned child: the bitmask of signals
/// the child has caught. SIGINT is signal 2, so its bit is `1 << (2 - 1)`.
///
/// A child that has not caught SIGINT still has the default disposition, and a
/// SIGINT sent to it terminates the process by signal instead of running the
/// graceful shutdown path. Reading the mask therefore proves the readiness
/// barrier is real rather than a timing coincidence. The check is Linux-only;
/// elsewhere the startup-diagnostic evidence above remains the barrier.
#[cfg(target_os = "linux")]
fn caught_sigint(child: &Child) -> bool {
    let status = std::fs::read_to_string(format!("/proc/{}/status", child.id()))
        .expect("read owned child /proc status");
    let mask = status
        .lines()
        .find_map(|line| line.strip_prefix("SigCgt:"))
        .and_then(|value| u64::from_str_radix(value.trim(), 16).ok())
        .expect("parse SigCgt from owned child /proc status");
    mask & (1 << 1) != 0
}

#[cfg(not(target_os = "linux"))]
fn caught_sigint(_child: &Child) -> bool {
    true
}

#[test]
fn startup_defaults_to_isolated_network_and_mcp_disabled() {
    let mut daemon = spawn_daemon(None, None);
    let lines = wait_for_ready(&mut daemon.child);
    // Owned-child readiness evidence: the child must still be running at the
    // readiness barrier, otherwise the interrupt below would target a process
    // that already exited for an unrelated reason.
    assert!(
        daemon.child.try_wait().expect("poll daemon").is_none(),
        "daemon exited before readiness; stderr: {}",
        lines.join("\n")
    );
    assert!(
        lines.iter().any(|line| {
            line.contains("sandbox posture")
                && line.contains("network=Isolated")
                && line.contains("mcp_disabled=true")
        }),
        "startup log did not state isolated network and MCP-disabled posture: {}",
        lines.join("\n")
    );
    assert!(
        lines
            .iter()
            .all(|line| !line.to_ascii_lowercase().contains("mcp error")),
        "unexpected MCP-related startup error: {}",
        lines.join("\n")
    );
    // Ordering evidence for the real defect this test guards: the readiness
    // barrier must not precede signal-handler installation, otherwise SIGINT
    // hits the default disposition and the process dies by signal.
    let signal_ready = lines
        .iter()
        .position(|line| line.contains(SIGNAL_READY))
        .expect("armed-signal-handler evidence");
    let sandbox_posture = lines
        .iter()
        .position(|line| line.contains("sandbox posture"))
        .expect("sandbox posture evidence");
    assert!(
        signal_ready < sandbox_posture,
        "shutdown signal handler was installed after the sandbox posture was reported: {}",
        lines.join("\n")
    );
    // Kernel-level proof that the owned child has replaced the default SIGINT
    // disposition before the interrupt below is sent.
    assert!(
        caught_sigint(&daemon.child),
        "owned child has not caught SIGINT at the readiness barrier; stderr: {}",
        lines.join("\n")
    );
    let status = interrupt_and_wait(&mut daemon.child);
    assert_eq!(
        status.code(),
        Some(0),
        "daemon did not exit cleanly after SIGINT (signal exit?: {:?})",
        status
    );
}

#[test]
fn explicit_mcp_stdio_opt_in_is_reported_at_startup() {
    let mut daemon = spawn_daemon(None, Some("1"));
    let lines = wait_for_ready(&mut daemon.child);
    assert!(
        lines.iter().any(|line| line.contains("mcp_disabled=false")),
        "startup log did not report the explicit MCP stdio opt-in: {}",
        lines.join("\n")
    );
    let status = interrupt_and_wait(&mut daemon.child);
    assert_eq!(status.code(), Some(0));
}

fn refused(exec_net: &str, needle: &str) {
    let mut daemon = spawn_daemon(Some(exec_net), None);
    // Bounded wait: a regression that lets the daemon start for an invalid or
    // allow network mode must fail the test, not hang it forever.
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let status = loop {
        if let Some(status) = daemon.child.try_wait().expect("poll refused daemon") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = daemon.child.kill();
            let _ = daemon.child.wait();
            panic!("kepik-daemon kept running instead of refusing KEPIK_EXEC_NET={exec_net}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    if let Some(mut pipe) = daemon.child.stderr.take() {
        use std::io::Read;
        pipe.read_to_string(&mut stderr).expect("read stderr");
    }
    assert!(
        !status.success(),
        "startup unexpectedly succeeded: {stderr}"
    );
    assert!(
        stderr.contains(needle),
        "stderr did not contain {needle:?}: {stderr}"
    );
}

#[test]
fn unknown_exec_net_value_refuses_startup() {
    refused("maybe", "KEPIK_EXEC_NET");
}

#[test]
fn allow_exec_net_value_refuses_startup() {
    refused("allow", "enforcement backend");
}

#[tokio::test]
async fn capabilities_report_declares_mcp_disabled_and_resolved_sandbox() {
    let root = tempfile::tempdir().expect("temporary state root");
    let daemon = Daemon::new(DaemonConfig::loopback(root.path())).expect("construct daemon");
    let report: Value = daemon.capabilities_report();
    assert_eq!(report["mcp"]["enabled"], false);
    assert_eq!(
        report["mcp"]["reason"],
        "MCP stdio mounts are disabled; set KEPIK_MCP_STDIO=1 to enable them"
    );
    assert_eq!(report["sandbox"]["network"], "isolated");
    let kind = if cfg!(windows) {
        "windows_mxc"
    } else if cfg!(target_os = "linux") {
        "bubblewrap"
    } else {
        "unsupported"
    };
    assert_eq!(report["sandbox"]["kind"], kind);
    assert_eq!(report["effects_posture"], "off");
    assert_eq!(report["effectful_tools_enabled"], false);
    assert!(!report["enabled_tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|name| name == "exec"));
    assert_eq!(report["sandbox"]["reason"], "No command capability granted");
}

#[cfg(windows)]
#[test]
fn windows_full_network_starts_and_reports_full() {
    // MXC may be unavailable on an unqualified host; the daemon must
    // still start (sandbox status reports availability separately) and
    // truthfully report the resolved Full mode.
    let mut daemon = spawn_daemon(Some("full"), None);
    let lines = wait_for_ready(&mut daemon.child);
    assert!(
        lines.iter().any(|line| line.contains("network=Full")),
        "startup log must report network=Full: {lines:?}"
    );
    let status = interrupt_and_wait(&mut daemon.child);
    assert!(status.success(), "daemon shutdown status: {status}");
}

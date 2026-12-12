//! Startup configuration and safety invariants for the `kepik-daemon` binary.
//!
//! These are black-box tests: they spawn the real binary with a controlled
//! environment. Native state must default to `~/.kepik`, never the
//! legacy `~/.kern` store, and malformed or unsafe startup settings must refuse
//! to start instead of being silently reinterpreted.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_kepik-daemon");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(10);

struct Run {
    exit_code: Option<i32>,
    stderr: String,
    timed_out: bool,
}

struct DaemonChild {
    child: Child,
    // Keep each binary's cwd isolated, including on the pre-fix red run.
    _cwd: tempfile::TempDir,
}

impl std::ops::Deref for DaemonChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl std::ops::DerefMut for DaemonChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_daemon(envs: &[(&str, Option<&str>)]) -> DaemonChild {
    spawn_daemon_with_stderr(envs, Stdio::piped())
}

fn spawn_daemon_with_stderr(envs: &[(&str, Option<&str>)], stderr: Stdio) -> DaemonChild {
    let cwd = tempfile::tempdir().expect("temporary cwd");
    let mut command = Command::new(BIN);
    command.env_clear().current_dir(cwd.path());
    for (key, value) in envs {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .expect("spawn the kepik-daemon binary");
    DaemonChild { child, _cwd: cwd }
}

fn read_stderr(mut child: DaemonChild, timeout: Duration) -> Run {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("poll kepik-daemon") {
            Some(status) => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                return Run {
                    exit_code: status.code(),
                    stderr,
                    timed_out: false,
                };
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                return Run {
                    exit_code: None,
                    stderr,
                    timed_out: true,
                };
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn assert_refused(run: &Run, needle: &str) {
    assert!(
        !run.timed_out,
        "kepik-daemon kept running instead of refusing startup; stderr:\n{}",
        run.stderr
    );
    assert_ne!(
        run.exit_code,
        Some(0),
        "kepik-daemon exited successfully instead of refusing startup; stderr:\n{}",
        run.stderr
    );
    assert!(
        run.stderr.contains(needle),
        "startup refusal did not mention {needle:?}; stderr:\n{}",
        run.stderr
    );
}

/// Wait until a stderr line contains `needle`, returning every line seen.
fn wait_for_stderr_line(child: &mut Child, needle: &str) -> Vec<String> {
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
    let mut lines = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                let matched = line.contains(needle);
                lines.push(line);
                if matched {
                    return lines;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => panic!(
                "kepik-daemon did not report {needle:?} within {STARTUP_TIMEOUT:?}; stderr lines:\n{}",
                lines.join("\n")
            ),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!(
                "kepik-daemon exited before reporting {needle:?}; stderr lines:\n{}",
                lines.join("\n")
            ),
        }
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn wait_for_dir(path: &std::path::Path) {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    while !path.is_dir() {
        assert!(
            Instant::now() < deadline,
            "expected startup to create {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn startup_uses_kepik_rust_native_under_home_by_default() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let mut child = spawn_daemon(&[
        ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
        ("KEPIK_HOME", None),
        ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ("KEPIK_READ_ONLY_SLICE", None),
    ]);
    let lines = wait_for_stderr_line(&mut child, "kepik-daemon starting on 127.0.0.1:0");
    assert!(
        lines.iter().all(|line| !line.contains(".kern/")),
        "default startup mentioned the legacy store: {lines:?}"
    );
    wait_for_dir(&home.path().join(".kepik").join("sessions"));
    stop(&mut child);
}

#[tokio::test]
async fn startup_serves_with_no_stderr_reader() {
    // A pipe whose reader is already gone creates EPIPE deterministically.
    // The daemon must still initialize and serve, not just print a banner.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let temporary_home = tempfile::tempdir().unwrap();
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let mut child = spawn_daemon_with_stderr(
        &[
            ("HOME", Some(temporary_home.path().to_str().unwrap())),
            ("KEPIK_DAEMON_BIND", Some(&address)),
        ],
        Stdio::from(writer),
    );
    let endpoint = format!("ws://{address}");
    let socket = tokio::time::timeout(STARTUP_TIMEOUT, async {
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "daemon exited before serving with no stderr reader"
            );
            if let Ok((socket, _)) = tokio_tungstenite::connect_async(&endpoint).await {
                break socket;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon must serve even with no stderr reader");
    assert!(temporary_home.path().join(".kepik/sessions").is_dir());
    drop(socket);
    stop(&mut child);
}

#[test]
fn startup_refuses_legacy_kepik_home() {
    let root = tempfile::tempdir().expect("temporary root");
    let legacy = root.path().join(".kern");
    let run = read_stderr(
        spawn_daemon(&[
            (
                "KEPIK_HOME",
                Some(legacy.to_str().expect("utf-8 legacy home")),
            ),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "KEPIK_HOME");
    assert!(
        !legacy.exists(),
        "refused startup must not create the legacy state directory"
    );
}

#[cfg(unix)]
#[test]
fn startup_rejects_symlink_destinations_for_legacy_state() {
    use std::os::unix::fs::symlink;

    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join(".kern");
    let relocated_legacy = home.path().join("relocated-legacy");
    let native = home.path().join("native");
    std::fs::create_dir(&relocated_legacy).unwrap();
    std::fs::create_dir(&native).unwrap();
    symlink(&relocated_legacy, &legacy).unwrap();
    symlink(&legacy, native.join("sessions")).unwrap();

    for path in [&relocated_legacy, &native] {
        let run = read_stderr(
            spawn_daemon(&[
                ("HOME", home.path().to_str()),
                ("KEPIK_HOME", path.to_str()),
                ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ]),
            REFUSAL_TIMEOUT,
        );
        assert_refused(&run, "legacy ~/.kern");
        assert_eq!(std::fs::read_dir(&relocated_legacy).unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[test]
fn startup_rejects_a_missing_directory_under_a_legacy_alias() {
    use std::os::unix::fs::symlink;

    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join(".kern");
    let alias = home.path().join("alias");
    std::fs::create_dir(&legacy).unwrap();
    symlink(&legacy, &alias).unwrap();
    let path = alias.join("absent");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", home.path().to_str()),
            ("KEPIK_HOME", path.to_str()),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "legacy ~/.kern");
    assert!(!legacy.join("absent").exists());
}

#[test]
fn startup_rejects_malformed_bind() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            (
                "KEPIK_HOME",
                Some(home.path().to_str().expect("utf-8 home")),
            ),
            ("KEPIK_DAEMON_BIND", Some("not a socket address")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "KEPIK_DAEMON_BIND");
}

#[test]
fn startup_rejects_non_loopback_bind() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            (
                "KEPIK_HOME",
                Some(home.path().to_str().expect("utf-8 home")),
            ),
            ("KEPIK_DAEMON_BIND", Some("0.0.0.0:8791")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "loopback");
}

#[test]
fn startup_rejects_empty_kepik_home() {
    let run = read_stderr(
        spawn_daemon(&[
            ("KEPIK_HOME", Some("")),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "KEPIK_HOME");
}

#[test]
fn startup_rejects_relative_kepik_home() {
    let run = read_stderr(
        spawn_daemon(&[
            ("KEPIK_HOME", Some("relative/native-state")),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "absolute");
}

#[test]
fn startup_requires_a_home_or_explicit_kepik_home() {
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", None),
            ("KEPIK_HOME", None),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "HOME");
}

#[test]
fn startup_enables_read_only_tools_by_default_without_explicit_home() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let mut child = spawn_daemon(&[
        ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
        ("KEPIK_HOME", None),
        ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
    ]);
    wait_for_stderr_line(&mut child, "kepik-daemon read-only slice: enabled");
    stop(&mut child);
}

#[test]
fn startup_read_only_slice_rejects_unknown_values() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            (
                "KEPIK_HOME",
                Some(home.path().to_str().expect("utf-8 home")),
            ),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_READ_ONLY_SLICE", Some("true")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "KEPIK_READ_ONLY_SLICE must be 0 or 1");
}

#[test]
fn startup_read_only_slice_reports_enabled_with_explicit_home() {
    let home = tempfile::tempdir().expect("temporary native state");
    let mut child = spawn_daemon(&[
        ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
        (
            "KEPIK_HOME",
            Some(home.path().to_str().expect("utf-8 home")),
        ),
        ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ("KEPIK_READ_ONLY_SLICE", Some("1")),
    ]);
    wait_for_stderr_line(&mut child, "kepik-daemon read-only slice: enabled");
    stop(&mut child);
}

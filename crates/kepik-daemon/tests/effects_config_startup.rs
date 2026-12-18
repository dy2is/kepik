//! Black-box startup tests for the effects postures.
//!
//! The daemon binary must default to `off`, refuse `on` outright, refuse an
//! unknown value, accept `staged` only with a verified disposable workspace
//! outside the repository, the user's home, and the daemon state, and accept
//! `project` without a workspace override (its root is the launch directory).

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_kepik-daemon");
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(10);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

struct Run {
    exit_code: Option<i32>,
    stderr: String,
    timed_out: bool,
}

fn spawn_daemon(envs: &[(&str, Option<&str>)]) -> Child {
    let cwd = tempfile::tempdir().expect("temporary cwd");
    spawn_daemon_at(cwd.path(), envs)
}

fn spawn_daemon_at(cwd: &std::path::Path, envs: &[(&str, Option<&str>)]) -> Child {
    let mut command = Command::new(BIN);
    command.env_clear().current_dir(cwd);
    for (key, value) in envs {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the kepik-daemon binary")
}

fn read_stderr(mut child: Child, timeout: Duration) -> Run {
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

#[test]
fn effects_default_posture_starts_as_off() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let mut child = spawn_daemon(&[
        ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
        ("KEPIK_HOME", None),
        ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ("KEPIK_EFFECTS", None),
        ("KEPIK_EFFECTS_WORKSPACE", None),
    ]);
    let lines = wait_for_stderr_line(&mut child, "kepik-daemon effects posture: off");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("kepik-daemon starting on 127.0.0.1:0")),
        "startup line missing before the posture line: {lines:?}"
    );
    stop(&mut child);
}

#[test]
fn effects_unknown_value_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("yes")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(
        &run,
        "KEPIK_EFFECTS must be one of off, staged, project, machine, on",
    );
}

#[test]
fn effects_project_posture_uses_the_launch_directory_without_an_override() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let project = tempfile::tempdir().expect("launch directory");
    let mut child = spawn_daemon_at(
        project.path(),
        &[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_HOME", None),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("project")),
            ("KEPIK_EFFECTS_WORKSPACE", None),
        ],
    );
    let lines = wait_for_stderr_line(&mut child, "kepik-daemon effects posture: project");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("kepik-daemon starting on 127.0.0.1:0")),
        "startup line missing before the posture line: {lines:?}"
    );
    stop(&mut child);
}

#[test]
fn effects_project_refuses_to_create_state_inside_the_launch_directory() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let project = tempfile::tempdir().expect("launch directory");
    let state = project.path().join("not-created");
    let run = read_stderr(
        spawn_daemon_at(
            project.path(),
            &[
                ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
                (
                    "KEPIK_HOME",
                    Some(state.to_str().expect("utf-8 KEPIK_HOME")),
                ),
                ("KEPIK_EFFECTS", Some("project")),
            ],
        ),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "outside the daemon state directory");
    assert!(!state.exists(), "startup must refuse before creating state");
}

#[test]
fn effects_project_refuses_an_effects_workspace() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("project")),
            (
                "KEPIK_EFFECTS_WORKSPACE",
                Some(workspace.path().to_str().expect("utf-8 workspace")),
            ),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(
        &run,
        "KEPIK_EFFECTS_WORKSPACE is not used by KEPIK_EFFECTS=project",
    );
}

#[test]
fn effects_on_is_refused_with_clear_message() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("on")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "KEPIK_EFFECTS=on is refused");
}

#[test]
fn staged_without_workspace_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("staged")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(
        &run,
        "KEPIK_EFFECTS=staged requires an explicit KEPIK_EFFECTS_WORKSPACE",
    );
}

#[test]
fn workspace_without_staged_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", None),
            (
                "KEPIK_EFFECTS_WORKSPACE",
                Some(workspace.path().to_str().expect("utf-8 workspace")),
            ),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(
        &run,
        "KEPIK_EFFECTS_WORKSPACE requires KEPIK_EFFECTS=staged",
    );
}

#[test]
fn staged_workspace_inside_home_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let workspace = home.path().join("effects");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("staged")),
            (
                "KEPIK_EFFECTS_WORKSPACE",
                Some(workspace.to_str().expect("utf-8 workspace")),
            ),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(
        &run,
        "KEPIK_EFFECTS_WORKSPACE must not be inside the user's home directory",
    );
    assert!(
        !workspace.exists(),
        "refused startup must not create the workspace"
    );
}

#[test]
fn staged_workspace_overlapping_kepik_home_refuses_startup() {
    // The workspace is the KEPIK_HOME itself (not under HOME's default native
    // name), with KEPIK_HOME set explicitly to that path.
    let kepik_home = tempfile::tempdir().expect("temporary KEPIK_HOME");
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            (
                "KEPIK_HOME",
                Some(kepik_home.path().to_str().expect("utf-8 KEPIK_HOME")),
            ),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("staged")),
            (
                "KEPIK_EFFECTS_WORKSPACE",
                Some(kepik_home.path().to_str().expect("utf-8 workspace")),
            ),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "must not overlap the daemon state directory");
}

#[test]
fn staged_workspace_inside_a_git_repository_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let repository = tempfile::tempdir().expect("temporary repository");
    std::fs::create_dir(repository.path().join(".git")).expect("fake .git directory");
    let workspace = repository.path().join("effects");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("staged")),
            (
                "KEPIK_EFFECTS_WORKSPACE",
                Some(workspace.to_str().expect("utf-8 workspace")),
            ),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "must not be inside a git repository");
}

#[test]
fn staged_non_empty_workspace_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let workspace = tempfile::tempdir().expect("temporary workspace");
    std::fs::write(workspace.path().join("keep.txt"), "existing").expect("seed file");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("staged")),
            (
                "KEPIK_EFFECTS_WORKSPACE",
                Some(workspace.path().to_str().expect("utf-8 workspace")),
            ),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "KEPIK_EFFECTS_WORKSPACE must be empty");
}

#[test]
fn staged_relative_workspace_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_EFFECTS", Some("staged")),
            ("KEPIK_EFFECTS_WORKSPACE", Some("relative/effects")),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "must be a non-empty absolute path");
}

#[test]
fn staged_read_only_slice_combination_refuses_startup() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let kepik_home = tempfile::tempdir().expect("temporary KEPIK_HOME");
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let run = read_stderr(
        spawn_daemon(&[
            ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
            (
                "KEPIK_HOME",
                Some(kepik_home.path().to_str().expect("utf-8 KEPIK_HOME")),
            ),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_READ_ONLY_SLICE", Some("1")),
            ("KEPIK_EFFECTS", Some("staged")),
            (
                "KEPIK_EFFECTS_WORKSPACE",
                Some(workspace.path().to_str().expect("utf-8 workspace")),
            ),
        ]),
        REFUSAL_TIMEOUT,
    );
    assert_refused(&run, "cannot be combined with KEPIK_EFFECTS=staged");
}

#[test]
fn staged_with_a_fresh_workspace_starts_and_reports_the_posture() {
    let home = tempfile::tempdir().expect("temporary HOME");
    let parent = tempfile::tempdir().expect("temporary workspace parent");
    let workspace = parent.path().join("effects");
    let mut child = spawn_daemon(&[
        ("HOME", Some(home.path().to_str().expect("utf-8 HOME"))),
        ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
        ("KEPIK_EFFECTS", Some("staged")),
        (
            "KEPIK_EFFECTS_WORKSPACE",
            Some(workspace.to_str().expect("utf-8 workspace")),
        ),
    ]);
    let lines = wait_for_stderr_line(&mut child, "kepik-daemon effects posture: staged");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("kepik-daemon starting on 127.0.0.1:0")),
        "startup line missing before the posture line: {lines:?}"
    );
    assert!(
        workspace.is_dir(),
        "staged startup creates the disposable workspace"
    );
    stop(&mut child);
}

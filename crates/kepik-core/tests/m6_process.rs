#![cfg(unix)]

//! M6 lane 5: durable process lifecycle and truthful postconditions.
//!
//! Every test uses real short-lived processes through the sandbox planner and a
//! passthrough bubblewrap fixture, so supervisor logic is exercised without
//! claiming containment (containment is lane 4's evidence).

use kepik_core::tools::process::{ProcessHandleSnapshot, ReconciliationDisposition};
use kepik_core::tools::{NetworkMode, Postcondition, ProcessSupervisor, SandboxConfig};
use kepik_core::TurnCancellation;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use tempfile::{tempdir, TempDir};

struct Fixture {
    supervisor: ProcessSupervisor,
    workspace: TempDir,
    kepik_home: TempDir,
    output: TempDir,
}

fn fixture() -> Fixture {
    let workspace = tempdir().unwrap();
    let kepik_home = tempdir().unwrap();
    let output = tempdir().unwrap();
    let bwrap = kepik_home.path().join("bwrap-fixture");
    fs::write(
        &bwrap,
        b"#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o755)).unwrap();
    let sandbox = SandboxConfig::with_bwrap(
        workspace.path(),
        kepik_home.path(),
        Some(bwrap),
        NetworkMode::Isolated,
    )
    .unwrap();
    let supervisor = ProcessSupervisor::new(sandbox, output.path()).unwrap();
    Fixture {
        supervisor,
        workspace,
        kepik_home,
        output,
    }
}

fn reopen(fixture: &Fixture) -> ProcessSupervisor {
    let sandbox = SandboxConfig::with_bwrap(
        fixture.workspace.path(),
        fixture.kepik_home.path(),
        Some(fixture.kepik_home.path().join("bwrap-fixture")),
        NetworkMode::Isolated,
    )
    .unwrap();
    ProcessSupervisor::new(sandbox, fixture.output.path()).unwrap()
}

async fn wait_terminal(supervisor: &ProcessSupervisor, handle: &str) -> ProcessHandleSnapshot {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let status = supervisor.status(handle).unwrap();
            if status.status != "running" {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("process did not reach a terminal status")
}

#[tokio::test]
async fn exit_without_probe_is_succeeded_never_landed() {
    let fixture = fixture();
    let run = fixture
        .supervisor
        .run_shell(
            "true",
            Some(Duration::from_secs(2)),
            NetworkMode::Isolated,
            &TurnCancellation::default(),
        )
        .await
        .unwrap();
    assert_eq!(run.outcome.exit_code, Some(0));
    assert_eq!(run.outcome.postcondition, Postcondition::Unknown);
    assert_eq!(run.outcome.classify_status(), "succeeded");
    let reason = run.outcome.postcondition_reason.unwrap_or_default();
    assert!(
        reason.contains("no cited path probe"),
        "postcondition must stay explicit in meta: {reason}"
    );
}

#[tokio::test]
async fn complete_cited_path_probe_is_landed_with_bounded_scope() {
    let fixture = fixture();
    let target = fixture.workspace.path().join("landed.txt");
    let run = fixture
        .supervisor
        .run_shell_with_paths(
            "printf landed > landed.txt",
            Some(Duration::from_secs(2)),
            NetworkMode::Isolated,
            &TurnCancellation::default(),
            &[target.to_string_lossy().into_owned()],
        )
        .await
        .unwrap();
    assert_eq!(run.outcome.postcondition, Postcondition::Landed);
    assert_eq!(run.outcome.classify_status(), "succeeded");
    let reason = run.outcome.postcondition_reason.unwrap_or_default();
    assert!(
        reason.contains("outside the cited paths"),
        "landed must state its scope: {reason}"
    );
}

#[tokio::test]
async fn clean_exit_with_unchanged_probe_is_succeeded_not_landed() {
    let fixture = fixture();
    let target = fixture.workspace.path().join("unchanged.txt");
    fs::write(&target, "same").unwrap();
    let run = fixture
        .supervisor
        .run_shell_with_paths(
            "true",
            Some(Duration::from_secs(2)),
            NetworkMode::Isolated,
            &TurnCancellation::default(),
            &[target.to_string_lossy().into_owned()],
        )
        .await
        .unwrap();
    // The probe is complete and negative; a clean exit still cannot prove that
    // no uncited effect landed, so the postcondition stays Unknown in meta
    // even though the run itself succeeded.
    assert_eq!(run.outcome.postcondition, Postcondition::Unknown);
    assert_eq!(run.outcome.classify_status(), "succeeded");
    assert_eq!(run.path_evidence[0].changed, Some(false));
}

#[tokio::test]
async fn unchanged_probe_after_cancel_is_not_landed() {
    let fixture = fixture();
    let target = fixture.workspace.path().join("cancelled.txt");
    fs::write(&target, "same").unwrap();
    let cancellation = kepik_core::TurnCancellation::default();
    let worker_cancellation = cancellation.clone();
    let supervisor = fixture.supervisor.clone();
    let cited = vec![target.to_string_lossy().into_owned()];
    let worker = tokio::spawn(async move {
        supervisor
            .run_shell_with_paths(
                "sleep 30",
                Some(Duration::from_secs(30)),
                NetworkMode::Isolated,
                &worker_cancellation,
                &cited,
            )
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    cancellation.cancel();
    let run = tokio::time::timeout(Duration::from_secs(3), worker)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.outcome.postcondition, Postcondition::NotLanded);
    assert_eq!(run.outcome.classify_status(), "aborted");
}

#[tokio::test]
async fn restart_reports_live_orphan_and_does_not_kill_it() {
    let fixture = fixture();
    let initial = fixture
        .supervisor
        .spawn_shell(
            "sleep 30",
            Some(Duration::from_secs(30)),
            NetworkMode::Isolated,
        )
        .unwrap();
    let fresh = reopen(&fixture);
    assert!(fresh.generation() > fixture.supervisor.generation());
    let report = fresh.reconciliation_report();
    assert_eq!(report.len(), 1, "one durable running record must reconcile");
    assert_eq!(report[0].handle, initial.handle);
    assert_eq!(report[0].disposition, ReconciliationDisposition::Orphaned);
    let snapshot = fresh.status(&initial.handle).unwrap();
    assert_eq!(snapshot.status, "uncertain");
    assert!(snapshot.orphaned);
    assert_eq!(snapshot.postcondition, Some(Postcondition::Unknown));
    let pid = snapshot.pid.expect("orphan keeps its pid");
    assert!(
        pid_is_alive(pid),
        "reconciliation must not kill the descendant"
    );
    // Explicit cleanup belongs to the original owner, not to reconciliation.
    fixture.supervisor.shutdown().await;
}

#[tokio::test]
async fn restart_reports_vanished_record_as_uncertain() {
    let fixture = fixture();
    let dead_pid = dead_pid();
    let record = ProcessHandleSnapshot {
        handle: "proc-999".into(),
        generation: 1,
        status: "running".into(),
        pid: Some(dead_pid),
        process_group_id: Some(dead_pid),
        starttime_ticks: None,
        output_path: fixture
            .output
            .path()
            .join("proc-999.log")
            .to_string_lossy()
            .into_owned(),
        exit_code: None,
        cancelled: false,
        timed_out: false,
        postcondition: None,
        postcondition_reason: None,
        output_truncated: false,
        benign_exit: false,
        orphaned: false,
        path_evidence: Vec::new(),
    };
    let handles = fixture.output.path().join("handles");
    fs::create_dir_all(&handles).unwrap();
    fs::write(
        handles.join("proc-999.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let fresh = reopen(&fixture);
    let report = fresh.reconciliation_report();
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].disposition, ReconciliationDisposition::Uncertain);
    assert!(!fresh.status("proc-999").unwrap().orphaned);
    assert!(fresh
        .status("proc-999")
        .unwrap()
        .postcondition_reason
        .unwrap_or_default()
        .contains("no live descendant"));
}

#[tokio::test]
async fn unknown_handle_is_still_not_found() {
    let fixture = fixture();
    let error = fixture.supervisor.status("proc-never-existed").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn handle_identity_does_not_reuse_after_restart() {
    let fixture = fixture();
    let first = fixture
        .supervisor
        .spawn_shell("true", Some(Duration::from_secs(2)), NetworkMode::Isolated)
        .unwrap();
    wait_terminal(&fixture.supervisor, &first.handle).await;
    let fresh = reopen(&fixture);
    let second = fresh
        .spawn_shell("true", Some(Duration::from_secs(2)), NetworkMode::Isolated)
        .unwrap();
    assert_ne!(first.handle, second.handle);
    assert!(fresh.generation() > first.generation);
    wait_terminal(&fresh, &second.handle).await;
}

fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("exit 0")
        .spawn()
        .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

fn pid_is_alive(pid: u32) -> bool {
    let result = unsafe { libc::kill(pid as i32, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

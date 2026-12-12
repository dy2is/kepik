#![cfg(target_os = "linux")]

use kepik_core::cancellation::TurnCancellation;
use kepik_core::quality::{
    ChangeSet, CheckRunner, CompletionEvidenceVerdict, MutationKind, MutationReceipt,
};
use std::path::PathBuf;
use std::time::Duration;
use tempfile::TempDir;

fn change_set() -> ChangeSet {
    ChangeSet::from_receipts(&[MutationReceipt::applied(
        "c1",
        "edit",
        "src/lib.rs",
        MutationKind::Modify,
        "a".repeat(64),
    )])
}

fn runner() -> (CheckRunner, TempDir, TempDir) {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(
        workspace.path().join("test-runner"),
        "#!/bin/sh\ncase \"$1\" in zero) printf 'running 0 tests\\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\\n' ;; *) printf 'running 3 tests\\ntest result: ok. 2 passed; 1 failed; 0 ignored; 0 measured\\n' ;; esac\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(workspace.path().join("test-runner"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(workspace.path().join("test-runner"), permissions).unwrap();
    }
    let runner = CheckRunner::new(workspace.path(), home.path(), None).unwrap();
    (runner, home, workspace)
}

#[tokio::test]
async fn green_run_with_collected_tests_is_verified() {
    let (runner, _home, _workspace) = runner();
    let changes = change_set();
    let result = runner
        .run(
            "unit",
            "./test-runner test",
            None,
            &TurnCancellation::default(),
            &changes,
        )
        .await;
    let receipt = result.receipt.unwrap();
    assert_eq!(receipt.change_set_sha256, changes.digest());
    assert_eq!(receipt.exit_code, 0);
    assert_eq!(receipt.collected_count, Some(3));
    assert!(receipt.authoritative_exit_status);
    assert_eq!(result.verdict, CompletionEvidenceVerdict::Verified);
}

#[tokio::test]
async fn nonzero_exit_is_unverified_and_truthful() {
    let (runner, _home, _workspace) = runner();
    let result = runner
        .run(
            "unit",
            "./test-runner test; exit 7",
            None,
            &TurnCancellation::default(),
            &change_set(),
        )
        .await;
    assert_eq!(result.receipt.as_ref().unwrap().exit_code, 7);
    assert!(!result.verdict.is_verified());
}

#[tokio::test]
async fn zero_collected_is_unverified() {
    let (runner, _home, _workspace) = runner();
    let result = runner
        .run(
            "unit",
            "./test-runner zero",
            None,
            &TurnCancellation::default(),
            &change_set(),
        )
        .await;
    assert_eq!(result.receipt.as_ref().unwrap().collected_count, Some(0));
    assert!(!result.verdict.is_verified());
}

#[tokio::test]
async fn masked_pipe_is_not_verified() {
    let (runner, _home, _workspace) = runner();
    let result = runner
        .run(
            "unit",
            "./test-runner test | tail -n 2",
            None,
            &TurnCancellation::default(),
            &change_set(),
        )
        .await;
    assert!(!result.receipt.as_ref().unwrap().authoritative_exit_status);
    assert!(!result.verdict.is_verified());
}

#[tokio::test]
async fn timeout_is_unverified() {
    let (runner, _home, _workspace) = runner();
    let result = runner
        .run(
            "unit",
            "sleep 2",
            Some(Duration::from_millis(50)),
            &TurnCancellation::default(),
            &change_set(),
        )
        .await;
    assert!(!result.verdict.is_verified());
    assert!(result
        .verdict
        .reasons()
        .contains(&"check_timed_out".to_owned()));
}

#[tokio::test]
async fn missing_bwrap_is_blocked_without_host_fallback() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let marker = workspace.path().join("must-not-exist");
    let runner = CheckRunner::new(
        workspace.path(),
        home.path(),
        Some(PathBuf::from("/missing/bwrap")),
    )
    .unwrap();
    let result = runner
        .run(
            "unit",
            format!("touch '{}'", marker.display()),
            None,
            &TurnCancellation::default(),
            &change_set(),
        )
        .await;
    assert!(result.receipt.is_none());
    assert!(result.verdict.is_blocked());
    assert!(!marker.exists());
}

#[tokio::test]
async fn further_edit_makes_the_receipt_stale() {
    let (runner, _home, _workspace) = runner();
    let initial = change_set();
    let result = runner
        .run(
            "unit",
            "./test-runner test",
            None,
            &TurnCancellation::default(),
            &initial,
        )
        .await;
    let receipt = result.receipt.unwrap();
    let current = ChangeSet::from_receipts(&[
        MutationReceipt::applied(
            "c1",
            "edit",
            "src/lib.rs",
            MutationKind::Modify,
            "a".repeat(64),
        ),
        MutationReceipt::applied(
            "c2",
            "edit",
            "src/next.rs",
            MutationKind::Modify,
            "b".repeat(64),
        ),
    ]);
    assert!(!receipt.is_fresh_for(&current));
}

#[tokio::test]
async fn uncertain_change_set_is_refused_before_spawn() {
    let (runner, _home, workspace) = runner();
    let marker = workspace.path().join("must-not-exist");
    let changes = ChangeSet::from_receipts(&[MutationReceipt::uncertain(
        "c1",
        "edit",
        Some("src/lib.rs".to_owned()),
    )]);
    let result = runner
        .run(
            "unit",
            format!("touch '{}'", marker.display()),
            None,
            &TurnCancellation::default(),
            &changes,
        )
        .await;
    assert!(result.receipt.is_none());
    assert_eq!(
        result.verdict,
        CompletionEvidenceVerdict::Blocked {
            reasons: vec!["uncertain_change_set".to_owned()],
        }
    );
    assert!(!marker.exists());
}

#[tokio::test]
async fn cancellation_is_blocked_before_spawn() {
    let (runner, _home, workspace) = runner();
    let marker = workspace.path().join("must-not-exist");
    let cancellation = TurnCancellation::default();
    cancellation.cancel();
    let result = runner
        .run(
            "unit",
            format!("touch '{}'", marker.display()),
            None,
            &cancellation,
            &change_set(),
        )
        .await;
    assert!(result.receipt.is_none());
    assert!(result.verdict.is_blocked());
    assert!(!marker.exists());
}

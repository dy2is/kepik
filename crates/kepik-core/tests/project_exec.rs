#![cfg(target_os = "linux")]

use kepik_core::journal::Journal;
use kepik_core::provider::ToolCall;
use kepik_core::tools::process::ProcessSupervisor;
use kepik_core::tools::registry::EffectsScope;
use kepik_core::tools::runtime::RuntimeToolHost;
use kepik_core::tools::sandbox::{NetworkMode, SandboxConfig};
use kepik_core::tools::{FsTool, ToolHost, ToolStatus};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

fn call(id: &str, cmd: &str, timeout_ms: Option<u64>) -> ToolCall {
    let mut args = json!({"cmd": cmd, "cited_paths": ["probe"]});
    if let Some(ms) = timeout_ms {
        args["timeout_ms"] = json!(ms);
    }
    ToolCall {
        id: id.into(),
        name: "exec".into(),
        arguments: args,
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    }
}

fn host() -> (RuntimeToolHost, Arc<Mutex<Journal>>, TempDir, TempDir) {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let journal = Arc::new(Mutex::new(Journal::new(home.path(), "exec-test").unwrap()));
    let files = FsTool::new(workspace.path()).unwrap();
    let host = RuntimeToolHost::for_project_with_exec(
        journal.clone(),
        files,
        "exec-test",
        home.path(),
        kepik_core::NetworkMode::Isolated,
    )
    .unwrap();
    (host, journal, home, workspace)
}

fn rows(journal: &Arc<Mutex<Journal>>) -> Vec<Value> {
    journal
        .lock()
        .unwrap()
        .read_all()
        .unwrap()
        .into_iter()
        .map(|e| e.to_value())
        .collect()
}

#[tokio::test]
async fn real_bwrap_exec_succeeds_without_approval_and_journals_truth() {
    let (host, journal, _home, workspace) = host();
    let result = host
        .execute(&call(
            "ok",
            "printf bounded > built.txt; printf proof > probe; printf stdout",
            None,
        ))
        .await;
    assert_eq!(result.status, ToolStatus::Succeeded, "{result:?}");
    assert_eq!(result.meta["exit_code"], json!(0));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("built.txt")).unwrap(),
        "bounded"
    );
    let events = rows(&journal);
    assert_eq!(
        events
            .iter()
            .map(|r| r["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["action", "effect_started", "tool_result"]
    );
    let receipt = &events[2];
    assert_eq!(receipt["exit_code"], json!(0));
    assert_eq!(receipt["timed_out"], json!(false));
    assert_eq!(receipt["cancelled"], json!(false));
    assert_eq!(receipt["output_truncated"], json!(false));
    assert!(!events.iter().any(|r| r["kind"] == "approval_request"));
}

#[tokio::test]
async fn project_tool_home_survives_reopen_but_temp_does_not() {
    let (tools, _journal, _home, workspace) = host();
    let seed = tools
        .execute(&call(
            "seed",
            r#"test -d "$HOME" && echo local > "$HOME/fixture" && touch "$TMPDIR/fixture""#,
            None,
        ))
        .await;
    assert_eq!(seed.meta["exit_code"], json!(0), "{seed:?}");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join(".kepik-home-linux/fixture")).unwrap(),
        "local\n"
    );
    let check = r#"test ! -e "$TMPDIR/fixture" && grep -q local "$HOME/fixture""#;
    let fresh = tools.execute(&call("check", check, None)).await;
    assert_eq!(fresh.meta["exit_code"], json!(0), "{fresh:?}");
    let (separate, _j, _h, _w) = host();
    let other = separate.execute(&call("other", check, None)).await;
    assert_ne!(other.meta["exit_code"], json!(0), "{other:?}");
}

#[tokio::test]
async fn bash_preserves_unhandled_failures_and_explicit_recovery() {
    let (host, journal, _home, workspace) = host();
    for (id, command, exit) in [
        (
            "sequence",
            "printf 'missing input' >&2; (exit 31); touch probe",
            31,
        ),
        (
            "pipeline",
            "printf 'missing input' >&2; (exit 23) | cat; touch probe",
            23,
        ),
    ] {
        let result = host.execute(&call(id, command, None)).await;
        assert_eq!(result.meta["exit_code"], exit, "{result:?}");
        assert!(result.text.contains(&format!("exit code {exit}, failed")));
        assert!(result.text.contains("missing input"));
        assert!(!workspace.path().join("probe").exists());
        assert_eq!(rows(&journal).last().unwrap()["exit_code"], exit);
    }
    let result = host
        .execute(&call(
            "handled",
            "false || printf handled; printf 'warning' >&2; touch probe",
            None,
        ))
        .await;
    assert_eq!(result.meta["exit_code"], 0, "{result:?}");
    assert!(result.text.contains("handled") && result.text.contains("warning"));
    assert!(workspace.path().join("probe").is_file());
}

#[tokio::test]
async fn real_bwrap_nonzero_exit_is_truthful() {
    let (host, journal, _home, _workspace) = host();
    let result = host
        .execute(&call(
            "bad",
            "printf proof > probe; printf err >&2; exit 23",
            None,
        ))
        .await;
    assert_eq!(result.status, ToolStatus::Failed);
    assert_eq!(result.meta["exit_code"], json!(23));
    assert_eq!(rows(&journal).last().unwrap()["exit_code"], json!(23));
    assert!(result.text.contains("[stderr]\nerr"), "{}", result.text);
    assert!(result.text.contains("exit code 23"));
    assert_eq!(rows(&journal).last().unwrap()["text"], result.text);
}

#[tokio::test]
async fn real_bwrap_unverified_exit_reports_why_even_without_output() {
    let (host, journal, _home, _workspace) = host();
    let mut request = call("quiet", "true", None);
    request.arguments = json!({"cmd": "true"});
    let result = host.execute(&request).await;
    assert_eq!(result.status, ToolStatus::Succeeded);
    assert_eq!(result.meta["exit_code"], json!(0));
    assert!(result.text.contains("exit code 0"), "{}", result.text);
    assert!(
        !result.text.contains("Verify any intended changes."),
        "a clean exit must not instruct re-verification: {}",
        result.text
    );
    assert!(result.meta["postcondition_reason"]
        .as_str()
        .unwrap()
        .contains("no cited path probe"));
    assert_eq!(rows(&journal).last().unwrap()["text"], result.text);
}

#[tokio::test]
async fn real_bwrap_hides_host_state_outside_paths_and_network() {
    let (host, _journal, home, workspace) = host();
    let state_marker = home.path().join("state-marker");
    let outside = TempDir::new().unwrap();
    let outside_marker = outside.path().join("outside-marker");
    let cmd = format!(
        "test ! -e '{state}'; test ! -e '{outside}'; ! (exec 3<>/dev/tcp/127.0.0.1/8791); printf safe > inside; printf proof > probe",
        state=state_marker.display(), outside=outside_marker.display());
    let result = host.execute(&call("isolated", &cmd, Some(5000))).await;
    assert_eq!(result.status, ToolStatus::Succeeded, "{result:?}");
    assert!(!state_marker.exists());
    assert!(!outside_marker.exists());
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("inside")).unwrap(),
        "safe"
    );
}

#[tokio::test]
async fn missing_bwrap_fails_closed_without_host_fallback() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let marker = workspace.path().join("must-not-exist");
    let journal = Arc::new(Mutex::new(Journal::new(home.path(), "missing").unwrap()));
    let files = FsTool::new(workspace.path()).unwrap();
    let sandbox =
        SandboxConfig::with_bwrap(workspace.path(), home.path(), None, NetworkMode::Isolated)
            .unwrap();
    let supervisor = ProcessSupervisor::new(sandbox, home.path().join("processes")).unwrap();
    let host = RuntimeToolHost::for_project(journal, files, "missing")
        .with_effects_scope(EffectsScope::WriteEditExec)
        .with_process_supervisor(supervisor);
    let result = host
        .execute(&call(
            "missing",
            &format!("touch '{}'", marker.display()),
            None,
        ))
        .await;
    assert!(!result.executed, "{result:?}");
    assert!(!marker.exists(), "host fallback executed the payload");
}

#[tokio::test]
async fn timeout_kills_process_group_and_records_timed_out() {
    let (host, journal, _home, workspace) = host();
    let result = host
        .execute(&call(
            "timeout",
            "(sleep 2; touch orphaned)& wait",
            Some(100),
        ))
        .await;
    assert!(result.executed);
    assert_eq!(result.meta["timed_out"], json!(true));
    assert_eq!(result.meta["timeout_ms"], json!(100));
    assert!(result.text.contains("timed out after 100 ms"), "{result:?}");
    assert!(result.text.contains("Partial effects"), "{result:?}");
    assert!(!result.text.contains("process exit code"), "{result:?}");
    assert_eq!(
        result.error_kind,
        Some(kepik_core::tools::ToolErrorKind::Timeout)
    );
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert!(!workspace.path().join("orphaned").exists());
    assert_eq!(rows(&journal).last().unwrap()["timed_out"], json!(true));
}

fn page(id: &str, handle: &str, offset: usize) -> ToolCall {
    let mut request = call(id, "unused", None);
    request.name = "read".into();
    request.arguments =
        json!({"path":format!("kepik-output://{handle}"),"offset":offset,"limit":1});
    request
}

#[tokio::test]
async fn project_reads_a_redacted_log_window_without_reexecution() {
    let (host, journal, home, workspace) = host();
    let request = call("long", "echo once >> probe; printf '%09000d' 0; printf 'été: [secret]private value[/secret] visible'; printf '%09000d' 0",None);
    let result = host.execute(&request).await;
    assert_eq!(result.meta["excerpt_truncated"], true, "{result:?}");
    let handle = result.meta["output_handle"].as_str().unwrap();
    assert!(result.text.contains(handle) && result.text.contains("kepik-output://process-1"));
    assert!(!result.text.contains("exec cat") && !result.text.contains("visible"));
    let read = host.execute(&page("middle", handle, 5)).await;
    assert_eq!(read.status, ToolStatus::Succeeded, "{read:?}");
    assert_eq!(read.meta["next_offset"], 6);
    assert!(read.text.contains("été") && read.text.contains("visible"));
    assert!(!read.text.contains("private value"));
    assert_eq!(read.meta["redacted_view"], true);
    // The same receipt belongs to this session, but switching to a
    // read-only host removes command-log access until exec is restored.
    let restricted = RuntimeToolHost::for_read_only_project(
        journal.clone(),
        FsTool::new(workspace.path()).unwrap(),
        "exec-test",
    );
    let refused = restricted.execute(&page("restricted", handle, 5)).await;
    assert_eq!(refused.status, ToolStatus::Rejected, "{refused:?}");
    assert_eq!(
        refused.error_kind,
        Some(kepik_core::tools::ToolErrorKind::Constraint)
    );
    assert!(!refused.executed && !refused.text.contains("visible"));
    assert!(refused.text.contains("execution scope"));
    let reopened = RuntimeToolHost::for_project_with_exec(
        journal.clone(),
        FsTool::new(workspace.path()).unwrap(),
        "exec-test",
        home.path(),
        kepik_core::NetworkMode::Isolated,
    )
    .unwrap();
    let again = reopened.execute(&page("resumed", handle, 5)).await;
    assert_eq!(again.status, ToolStatus::Succeeded, "{again:?}");
    assert!(!again.text.contains("private value") && again.text.contains("visible"));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("probe")).unwrap(),
        "once\n"
    );
    assert_eq!(
        rows(&journal)
            .iter()
            .filter(|r| r["kind"] == "action" && r["tool"] == "exec")
            .count(),
        1
    );
}

#[tokio::test]
async fn log_windows_require_current_receipt_and_matching_bytes() {
    let (runner, _journal, _home, _workspace) = host();
    let long = runner
        .execute(&call("long", "printf '%015000d' 0", None))
        .await;
    let handle = long.meta["output_handle"].as_str().unwrap();
    let (other, other_journal, _other_home, _other_root) = host();
    let other_logs = other_journal
        .lock()
        .unwrap()
        .session_dir()
        .join("processes");
    let path = long.meta["output_path"].as_str().unwrap();
    std::fs::copy(path, other_logs.join(format!("{handle}.log"))).unwrap();
    let foreign = other.execute(&page("foreign", handle, 1)).await;
    assert!(!foreign.executed, "{foreign:?}");
    for (i, bad) in [
        path,
        "../process-1",
        "process-01",
        "process-999999",
        "proc-1",
    ]
    .iter()
    .enumerate()
    {
        let denied = runner.execute(&page(&format!("bad-{i}"), bad, 1)).await;
        assert!(!denied.executed, "{denied:?}");
    }
    let mut kill = page("kill", handle, 1);
    kill.name = "proc".into();
    kill.arguments = json!({"op":"kill","handle":handle});
    assert!(!runner.execute(&kill).await.executed);
    let mut large = page("big", handle, 1);
    large.arguments["limit"] = 20001.into();
    assert!(!runner.execute(&large).await.executed);
    std::fs::write(path, "unexpected file replacement").unwrap();
    let changed = runner.execute(&page("changed", handle, 1)).await;
    assert!(
        !changed.executed && !changed.text.contains("unexpected file"),
        "{changed:?}"
    );
}

#[tokio::test]
async fn project_commands_are_foreground_and_legacy_false_flags_work() {
    let (host, _journal, _home, workspace) = host();
    let mut request = call("bg", "echo illegal > probe", None);
    request.arguments["background"] = true.into();
    let refused = host.execute(&request).await;
    assert!(
        !refused.executed && refused.text.contains("foreground"),
        "{refused:?}"
    );
    assert!(!workspace.path().join("probe").exists());
    request.id = "fg".into();
    request.arguments =
        json!({"cmd":"echo ok > probe","cited_paths":["probe"],"net":false,"background":false});
    let done = host.execute(&request).await;
    assert_eq!(done.status, ToolStatus::Succeeded, "{done:?}");
}

#[tokio::test]
async fn no_success_when_a_compound_command_ends_in_failure() {
    let (host, _journal, _home, _workspace) = host();
    let mut request = call("compound", "unused", None);
    request.arguments = json!({"cmd":"test -d .; printf 'failure' >&2; exit 1"});
    let result = host.execute(&request).await;
    assert!(result.executed && result.text.contains("exit code 1, failed"));
    assert_eq!(result.meta["benign_exit"], false);
    let prefix = result.meta["console_prefix_bytes"].as_u64().unwrap() as usize;
    let suffix = result.meta["console_footer_bytes"].as_u64().unwrap() as usize;
    assert_eq!(
        &result.text[prefix..result.text.len() - suffix],
        "[stderr]\nfailure"
    );
}

#[tokio::test]
async fn none_and_staged_scopes_refuse_exec_before_spawn() {
    for scope in [EffectsScope::None, EffectsScope::WriteEdit] {
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let journal = Arc::new(Mutex::new(
            Journal::new(home.path(), scope.as_str()).unwrap(),
        ));
        let host = RuntimeToolHost::new(journal, workspace.path(), scope.as_str())
            .unwrap()
            .with_effects_scope(scope);
        let result = host.execute(&call("refused", "touch nope", None)).await;
        assert!(!result.executed, "scope {} executed", scope.as_str());
        assert!(!workspace.path().join("nope").exists());
    }
}

#[tokio::test]
async fn foreground_observations_distinguish_exit_streams_and_cited_files() {
    let (host, journal, _home, workspace) = host();
    std::fs::write(workspace.path().join("old"), "old").unwrap();
    let mut request = call("observations", "unused", None);
    request.arguments = json!({
        "cmd":"printf ok; printf test > new; : > empty",
        "cited_paths":["new","new","old","missing","empty"]
    });
    let receipt = host.execute(&request).await;
    assert_eq!(receipt.status, ToolStatus::Succeeded);
    assert_eq!(receipt.meta["postcondition"], "unknown");
    assert!(
        receipt
            .text
            .contains("created, unchanged, absent, created empty."),
        "{receipt:?}"
    );
    let start = receipt.meta["console_prefix_bytes"].as_u64().unwrap() as usize;
    let suffix = receipt.meta["console_footer_bytes"].as_u64().unwrap() as usize;
    assert_eq!(&receipt.text[start..receipt.text.len() - suffix], "ok");
    assert_eq!(rows(&journal).last().unwrap()["text"], receipt.text);
    for (id, command, silent) in [
        ("silent", "exit 37", true),
        ("loud", "printf 'No console output' >&2; exit 37", false),
    ] {
        let mut request = call(id, command, None);
        request.arguments = json!({"cmd":command});
        let receipt = host.execute(&request).await;
        assert_eq!(receipt.status, ToolStatus::Failed);
        assert_eq!(receipt.meta["console_silent"], silent);
        assert_eq!(receipt.text.contains("exit code alone"), silent);
        assert!(!receipt.text.contains("read the project log"));
    }
    let mut request = call("missing", "unused", None);
    request.name = "read".to_owned();
    request.arguments = json!({"path":"missing"});
    let receipt = host.execute(&request).await;
    assert_eq!(receipt.meta["input_missing"], true, "{receipt:?}");
}

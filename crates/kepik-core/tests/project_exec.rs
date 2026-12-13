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
    let host =
        RuntimeToolHost::for_project_with_exec(journal.clone(), files, "exec-test", home.path())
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
    assert_eq!(result.status, ToolStatus::Uncertain);
    assert_eq!(result.meta["exit_code"], json!(0));
    assert!(result.text.contains("exit code 0"), "{}", result.text);
    assert!(result.text.contains("no cited path probe"));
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
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert!(!workspace.path().join("orphaned").exists());
    assert_eq!(rows(&journal).last().unwrap()["timed_out"], json!(true));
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

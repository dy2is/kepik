//! Absolute file grants must not relocate this project or expose daemon state.
#![cfg(any(windows, target_os = "linux"))]
use kepik_core::{
    provider::ToolCall,
    tools::{ToolHost, WorkspaceAccess},
    FsTool, Journal, NetworkMode, RuntimeToolHost, ToolStatus,
};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn call(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: args,
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    }
}

fn host(project: &Path, state: &Path, id: &str, access: WorkspaceAccess) -> RuntimeToolHost {
    let journal = Arc::new(Mutex::new(Journal::new(state, id).unwrap()));
    RuntimeToolHost::for_workspace_with_exec(
        journal,
        FsTool::new(project).unwrap(),
        id,
        state,
        NetworkMode::Isolated,
        access,
    )
    .unwrap()
}

#[tokio::test]
async fn machine_files_keep_relative_paths_local_and_allow_explicit_absolute_paths() {
    let base = tempfile::tempdir().unwrap();
    let project = base.path().join("project");
    let other = base.path().join("other folder");
    let state = base.path().join("private state");
    for dir in [&project, &other, &state] {
        fs::create_dir(dir).unwrap();
    }
    let external = other.join("shared.txt");
    fs::write(project.join("shared.txt"), "project fixture").unwrap();
    fs::write(&external, "neighbor fixture").unwrap();
    let machine = host(&project, &state, "machine", WorkspaceAccess::MachineFiles);
    let limited = host(&project, &state, "limited", WorkspaceAccess::Project);
    assert_eq!(
        machine.project_workspace().unwrap().workspace_root(),
        project.canonicalize().unwrap()
    );
    assert_eq!(machine.exec_network(), NetworkMode::Isolated);
    let list = machine.execute(&call("list", "list_dir", json!({}))).await;
    assert!(
        list.text.contains("shared.txt") && !list.text.contains("other folder"),
        "{list:?}"
    );
    let local = machine
        .execute(&call("local", "read", json!({"path":"shared.txt"})))
        .await;
    assert!(local.text.contains("project fixture"), "{local:?}");
    let read = call("outside", "read", json!({"path":external}));
    let refused = limited.execute(&read).await;
    assert!(
        !refused.executed && !refused.text.contains("neighbor fixture"),
        "{refused:?}"
    );
    let permitted = machine.execute(&read).await;
    assert!(permitted.text.contains("neighbor fixture"), "{permitted:?}");
    assert_eq!(permitted.meta["capability_id"], "machine:rw");
    let search = machine
        .execute(&call(
            "search",
            "glob",
            json!({"path":other,"pattern":"*.txt"}),
        ))
        .await;
    assert_eq!(Path::new(search.text.trim()), external);
    let edit = call(
        "patch",
        "edit",
        json!({"path":search.text, "old_str":"neighbor", "new_str":"changed"}),
    );
    assert!(!limited.execute(&edit).await.executed);
    let result = machine.execute(&edit).await;
    assert_eq!(result.status, ToolStatus::Succeeded, "{result:?}");
    assert_eq!(result.meta["capability_id"], "machine:rw");
    assert_eq!(fs::read_to_string(&external).unwrap(), "changed fixture");
    let created = other.join("new.txt");
    let write = machine
        .execute(&call(
            "create",
            "write",
            json!({"path":created, "content":"new"}),
        ))
        .await;
    assert_eq!(write.status, ToolStatus::Succeeded, "{write:?}");
    assert_eq!(fs::read_to_string(created).unwrap(), "new");
    assert_eq!(
        fs::read_to_string(project.join("shared.txt")).unwrap(),
        "project fixture"
    );
    let events = Journal::open_existing(&state, "machine")
        .unwrap()
        .read_all()
        .unwrap();
    for id in ["patch", "create"] {
        let kinds = events
            .iter()
            .filter(|e| e.get("call_id").and_then(Value::as_str) == Some(id))
            .filter_map(|e| e.kind())
            .collect::<Vec<_>>();
        assert_eq!(kinds, ["action", "effect_started", "tool_result"]);
    }
}

#[tokio::test]
async fn machine_files_filter_protected_state_from_direct_and_recursive_access() {
    let base = tempfile::tempdir().unwrap();
    let project = base.path().join("project");
    let tree = base.path().join("outside");
    let state = tree.join("custom-state");
    fs::create_dir(&project).unwrap();
    fs::create_dir_all(&state).unwrap();
    let private = state.join("private.txt");
    fs::write(&private, "canary protected").unwrap();
    fs::write(tree.join("ok.txt"), "canary visible").unwrap();
    fs::hard_link(&private, tree.join("alias.txt")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&state, tree.join("linked")).unwrap();
    let machine = host(&project, &state, "machine", WorkspaceAccess::MachineFiles);
    for (id, name, args) in [
        ("hidden", "read", json!({"path":private})),
        (
            "private",
            "write",
            json!({"path":private, "expected":"canary protected","content":"bad"}),
        ),
        (
            "new",
            "write",
            json!({"path":state.join("new.txt"), "content":"bad"}),
        ),
        ("link", "read", json!({"path":tree.join("alias.txt")})),
        (
            "alias",
            "write",
            json!({"path":tree.join("alias.txt"), "expected":"canary protected","content":"bad"}),
        ),
        ("state", "list_dir", json!({"path":state})),
        (
            "traverse",
            "read",
            json!({"path":project.join("../outside/ok.txt")}),
        ),
        ("relative", "read", json!({"path":"../outside/ok.txt"})),
        (
            "symlink",
            "read",
            json!({"path":tree.join("linked/private.txt")}),
        ),
    ] {
        let result = machine.execute(&call(id, name, args)).await;
        assert_ne!(result.status, ToolStatus::Succeeded, "{id}: {result:?}");
        assert!(
            !result.text.contains("canary protected"),
            "{id}: {result:?}"
        );
    }
    let list = machine
        .execute(&call("list", "list_dir", json!({"path":tree})))
        .await;
    assert!(
        list.text.contains("ok.txt") && !list.text.contains("custom-state"),
        "{list:?}"
    );
    let grep = machine
        .execute(&call(
            "grep",
            "grep",
            json!({"path":tree,"pattern":"canary"}),
        ))
        .await;
    assert!(
        grep.text.contains("canary visible") && !grep.text.contains("canary protected"),
        "{grep:?}"
    );
    let glob = machine
        .execute(&call(
            "glob",
            "glob",
            json!({"path":tree,"pattern":"*.txt"}),
        ))
        .await;
    assert!(
        glob.text.contains("ok.txt") && !glob.text.contains("private.txt"),
        "{glob:?}"
    );
    assert_eq!(fs::read_to_string(&private).unwrap(), "canary protected");
    assert!(!state.join("new.txt").exists());
    assert_eq!(
        fs::read_to_string(tree.join("alias.txt")).unwrap(),
        "canary protected"
    );
}

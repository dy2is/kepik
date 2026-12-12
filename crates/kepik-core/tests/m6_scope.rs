//! m6-scope: the explicit, closed effects scope in the tool layer.
//!
//! The user authorization (CLAUDE.md "APPROVED SECOND SLICE") admits exactly
//! `read`, `write`, and `edit`, inside a disposable workspace, with approval.
//! Slice 1.1 adds the read-only discovery family (`glob`, `grep`, `list_dir`),
//! which rides with `read` in every scope. These tests pin the descriptor-level
//! contract: the default scope exposes exactly the read-only slice,
//! `EffectsScope::WriteEdit` exposes exactly `{read, write, edit}` plus that family,
//! no scope can ever expose a process/network/other family, and a host that
//! enforces only the default boundary refuses every non-advertised tool before
//! any policy or approval is consulted.

use kepik_core::provider::ToolCall;
use kepik_core::tools::registry::{builtin_descriptor, builtin_descriptors, EffectsScope};
use kepik_core::tools::{ToolErrorKind, ToolHost};
use kepik_core::{Journal, RuntimeToolHost, ToolStatus};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

fn available_names(scope: EffectsScope) -> Vec<String> {
    builtin_descriptors(scope)
        .into_iter()
        .filter(|descriptor| descriptor.available)
        .map(|descriptor| descriptor.name)
        .collect()
}

fn call(name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: format!("call-{name}"),
        name: name.into(),
        arguments,
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    }
}

#[test]
fn default_scope_exposes_only_read() {
    let mut names = available_names(EffectsScope::None);
    names.sort();
    assert_eq!(names, ["glob", "grep", "list_dir", "read"]);
}

#[test]
fn write_edit_scope_exposes_exactly_read_write_edit() {
    let mut names = available_names(EffectsScope::WriteEdit);
    names.sort();
    assert_eq!(names, ["edit", "glob", "grep", "list_dir", "read", "write"]);
}

#[test]
fn no_scope_exposes_process_network_or_other_families() {
    // Every family other than read/write/edit stays unavailable AND carries a
    // quarantine reason in every scope. This is the hard ceiling on the slice.
    for scope in [EffectsScope::None, EffectsScope::WriteEdit] {
        for descriptor in builtin_descriptors(scope) {
            let admitted = matches!(
                descriptor.name.as_str(),
                "read" | "write" | "edit" | "glob" | "grep" | "list_dir"
            );
            if !admitted {
                assert!(
                    !descriptor.available,
                    "{} became available in scope {:?}",
                    descriptor.name, scope
                );
                assert!(
                    descriptor.reason.is_some(),
                    "{} lacks a quarantine reason in scope {:?}",
                    descriptor.name,
                    scope
                );
            }
        }
        // exec is the canonical process family; proc and fetch are absent from
        // the slice regardless of scope.
        for name in ["exec", "proc", "fetch"] {
            let descriptor = builtin_descriptor(name).expect("registered descriptor");
            assert!(!descriptor.available, "{name} available in {:?}", scope);
        }
    }
}

#[test]
fn default_scope_admits_nothing_but_the_read_only_family() {
    for descriptor in builtin_descriptors(EffectsScope::None) {
        assert_eq!(
            EffectsScope::None.admits(&descriptor),
            matches!(
                descriptor.name.as_str(),
                "read" | "glob" | "grep" | "list_dir"
            ),
            "default scope admission drifted for {}",
            descriptor.name
        );
    }
}

#[test]
fn legacy_boolean_call_sites_cannot_widen_scope() {
    // The pre-scope boolean API is retained only so already-merged lanes keep
    // compiling. Both values select the default scope; neither can reach
    // WriteEdit.
    assert_eq!(
        builtin_descriptors(false),
        builtin_descriptors(EffectsScope::None)
    );
    assert_eq!(
        builtin_descriptors(true),
        builtin_descriptors(EffectsScope::None)
    );
}

#[tokio::test]
async fn read_only_host_refuses_non_advertised_tool_before_policy() {
    // The default (None) scope advertises only `read`. A host enforcing that
    // boundary must reject every other tool before any policy or approval is
    // consulted — the existing refusal path, not a new one.
    let workspace = tempfile::tempdir().unwrap();
    let journal = Arc::new(Mutex::new(
        Journal::new(workspace.path().join("kern-home"), "session").unwrap(),
    ));
    let host = RuntimeToolHost::new(journal, workspace.path(), "session")
        .unwrap()
        .with_read_only_tools();

    let forbidden = [
        (
            "write",
            json!({"path": "a.txt", "content": "x", "expected": ""}),
        ),
        (
            "edit",
            json!({"path": "a.txt", "old_str": "x", "new_str": "y"}),
        ),
        ("exec", json!({"cmd": "printf nope"})),
        ("proc", json!({"op": "status", "handle": "proc-1"})),
        ("fetch", json!({"url": "https://example.invalid/"})),
        // The read-only scope must still refuse the mutating families; the
        // discovery family itself is now admitted there (slice 1.1).
    ];
    for (name, arguments) in forbidden {
        let result = host.execute(&call(name, arguments)).await;
        assert_eq!(result.status, ToolStatus::Rejected, "tool {name}");
        assert!(!result.executed, "tool {name} executed");
        assert_eq!(
            result.error_kind,
            Some(ToolErrorKind::Constraint),
            "tool {name}"
        );
    }
}

use kepik_core::tools::policy::ApprovalRules;
use kepik_core::tools::{
    ApprovalRule, PolicyContext, PolicyDecision, PolicyEngine, ToolCallEnvelope, ToolErrorKind,
};
use kepik_types::{TerritoryAccessMode, TerritoryLease};
use serde_json::json;

const MUTATIONS: [&str; 2] = ["write", "edit"];

fn call(tool: &str, path: &str) -> ToolCallEnvelope {
    ToolCallEnvelope {
        protocol: "kepik.tool.v1".into(),
        call_id: "test-call".into(),
        session_id: "test-session".into(),
        tool: tool.into(),
        arguments: json!({"path": path}),
        turn_start_event: None,
        deadline_ms: None,
        parent_call_id: None,
        extra: Default::default(),
    }
}

fn lease(prefix: &str, mode: TerritoryAccessMode) -> TerritoryLease {
    TerritoryLease::new("child", prefix, mode, 1)
}

fn context() -> PolicyContext {
    PolicyContext {
        workspace_write: true,
        ..PolicyContext::default()
    }
}

fn assert_permission_denied(decision: PolicyDecision, expected_reason: &str) {
    let PolicyDecision::Reject { error_kind, reason } = decision else {
        panic!("expected a permission rejection, got {decision:?}");
    };
    assert_eq!(error_kind, ToolErrorKind::Permission);
    assert!(
        reason.contains(expected_reason),
        "unexpected reason: {reason}"
    );
}

fn assert_mutations_denied(lease: &TerritoryLease, path: &str, reason: &str) {
    for tool in MUTATIONS {
        assert_permission_denied(
            PolicyEngine.evaluate_in_context(
                &call(tool, path),
                context().with_territory_lease(lease, None, None),
            ),
            reason,
        );
    }
}

#[test]
fn read_write_lease_covers_exact_or_nested_paths_in_any_normalized_prefix() {
    let mut lease = lease("./src//foo/./", TerritoryAccessMode::ReadWrite);
    lease.paths.push("/docs/reference/".into());
    for tool in MUTATIONS {
        for path in ["src/foo", "./src/foo/nested/file", "docs/./reference/file"] {
            let decision = PolicyEngine.evaluate_in_context(
                &call(tool, path),
                context().with_territory_lease(&lease, None, None),
            );
            assert!(
                matches!(decision, PolicyDecision::RequireApproval { family, .. } if family == "workspace:rw"),
                "{tool} {path} must still require approval"
            );
        }
    }
}

#[test]
fn empty_prefix_denotes_the_whole_workspace_root() {
    let lease = lease("", TerritoryAccessMode::ReadWrite);
    for tool in MUTATIONS {
        assert!(matches!(
            PolicyEngine.evaluate_in_context(
                &call(tool, "any/nested/file"),
                context().with_territory_lease(&lease, None, None),
            ),
            PolicyDecision::RequireApproval { .. }
        ));
    }
}

#[test]
fn sibling_and_prefix_lookalike_paths_are_outside_the_lease() {
    let lease = lease("/src/foo", TerritoryAccessMode::ReadWrite);
    for path in ["src/other/file", "src/foo2/file", "src/foo_extra/file"] {
        assert_mutations_denied(&lease, path, "outside the territory lease boundary");
    }
}

#[test]
fn even_a_workspace_wide_lease_rejects_invalid_mutation_paths() {
    let lease = lease(".", TerritoryAccessMode::ReadWrite);
    for path in [
        "../outside",
        "src/foo/../outside",
        "src\\..\\outside",
        "/src/foo",
        "src\0foo",
        "",
        ".",
        "./",
        "src\\foo/file",
    ] {
        assert_mutations_denied(&lease, path, "territory lease requires");
    }
    for tool in MUTATIONS {
        assert!(matches!(
            PolicyEngine.evaluate_in_context(
                &call(tool, "src/file"),
                context().with_territory_lease(&lease, None, None),
            ),
            PolicyDecision::RequireApproval { .. }
        ));
    }
}

#[test]
fn invalid_prefix_fails_closed_even_with_a_matching_additional_prefix() {
    for prefix in ["src/../other", "src\0foo"] {
        let mut lease = lease(prefix, TerritoryAccessMode::ReadWrite);
        lease.paths.push("src/foo".into());
        assert_mutations_denied(&lease, "src/foo/file", "invalid path prefix");
    }
}

#[test]
fn read_only_or_revoked_lease_rejects_both_mutations_but_does_not_limit_reads() {
    let readonly = lease("src/foo", TerritoryAccessMode::ReadOnly);
    let mut revoked = lease("src/foo", TerritoryAccessMode::ReadWrite);
    revoked.revoked = true;
    for (lease, reason) in [(&readonly, "read-only"), (&revoked, "revoked")] {
        assert_mutations_denied(lease, "src/foo/file", reason);
        assert_eq!(
            PolicyEngine.evaluate_in_context(
                &call("read", "src/other/file"),
                context().with_territory_lease(lease, None, None),
            ),
            PolicyDecision::Allow
        );
        assert_permission_denied(
            PolicyEngine.evaluate_in_context(
                &call("read", "../outside"),
                context().with_territory_lease(lease, None, None),
            ),
            "not rooted in the session workspace",
        );
    }
}

#[test]
fn either_expiry_limit_rejects_mutations_at_and_after_the_boundary() {
    let mut lease = lease("src/foo", TerritoryAccessMode::ReadWrite);
    lease.expires_at = Some(10.0);
    lease.expires_seq = Some(5);
    for tool in MUTATIONS {
        let target = call(tool, "src/foo/file");
        for (now, seq) in [(10.0, 4), (10.5, 4), (9.0, 5), (9.0, 6)] {
            assert_permission_denied(
                PolicyEngine.evaluate_in_context(
                    &target,
                    context().with_territory_lease(&lease, Some(now), Some(seq)),
                ),
                "expired",
            );
        }
        assert!(matches!(
            PolicyEngine.evaluate_in_context(
                &target,
                context().with_territory_lease(&lease, Some(9.0), Some(4)),
            ),
            PolicyDecision::RequireApproval { .. }
        ));
    }
}

#[test]
fn absent_or_nonfinite_expiry_inputs_fail_closed() {
    let mut lease = lease("src/foo", TerritoryAccessMode::ReadWrite);
    lease.expires_at = Some(10.0);
    lease.expires_seq = Some(5);
    for tool in MUTATIONS {
        let target = call(tool, "src/foo/file");
        for (now, seq) in [
            (None, Some(4)),
            (Some(9.0), None),
            (Some(f64::NAN), Some(4)),
        ] {
            assert_permission_denied(
                PolicyEngine
                    .evaluate_in_context(&target, context().with_territory_lease(&lease, now, seq)),
                "expiration cannot be verified",
            );
        }
    }
    lease.expires_at = Some(f64::INFINITY);
    assert_permission_denied(
        PolicyEngine.evaluate_in_context(
            &call("edit", "src/foo/file"),
            context().with_territory_lease(&lease, Some(9.0), Some(4)),
        ),
        "expiration cannot be verified",
    );
}

#[test]
fn lease_cannot_override_readonly_and_always_rule_cannot_override_lease() {
    let lease = lease("src/foo", TerritoryAccessMode::ReadWrite);
    let readonly = PolicyContext {
        readonly: true,
        ..context()
    };
    let mut rules = ApprovalRules::default();
    rules.insert("workspace:rw", ApprovalRule::Always);
    for tool in MUTATIONS {
        assert_permission_denied(
            PolicyEngine.evaluate_in_context(
                &call(tool, "src/foo/file"),
                readonly.clone().with_territory_lease(&lease, None, None),
            ),
            "readonly mode",
        );
        assert_permission_denied(
            PolicyEngine.evaluate_in_context_with_rules(
                &call(tool, "src/other/file"),
                context().with_territory_lease(&lease, None, None),
                &rules,
            ),
            "outside the territory lease boundary",
        );
    }
}

#[test]
fn no_lease_preserves_existing_read_mutation_and_traversal_decisions() {
    let context = PolicyContext::default();
    assert_eq!(
        PolicyEngine.evaluate(&call("read", "src/other/file"), context.clone()),
        PolicyDecision::Allow
    );
    for tool in MUTATIONS {
        assert_eq!(
            PolicyEngine.evaluate(&call(tool, "src/other/file"), context.clone()),
            PolicyDecision::RequireApproval {
                family: "workspace:rw".into(),
                description: format!("{tool} src/other/file"),
            }
        );
        assert_permission_denied(
            PolicyEngine.evaluate(&call(tool, "../outside"), context.clone()),
            "not rooted in the session workspace",
        );
    }
}

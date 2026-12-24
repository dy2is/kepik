use super::capability::validate_relative;
use super::model::{ToolCallEnvelope, ToolErrorKind};
use kepik_types::{normalize_lease_prefix, TerritoryLease};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRule {
    Never,
    Always,
}

/// A family rule is a durable user decision, not a capability grant.
/// `Never` is sticky and wins over every `Always` for the same family.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRules {
    families: BTreeMap<String, ApprovalRule>,
}

impl ApprovalRules {
    pub fn insert(&mut self, family: impl Into<String>, rule: ApprovalRule) {
        self.families
            .entry(family.into())
            .and_modify(|current| {
                if rule == ApprovalRule::Never {
                    *current = rule;
                }
            })
            .or_insert(rule);
    }

    pub fn get(&self, family: &str) -> Option<ApprovalRule> {
        self.families.get(family).copied()
    }

    pub fn apply(&self, decision: PolicyDecision) -> PolicyDecision {
        let PolicyDecision::RequireApproval {
            family,
            description,
        } = decision
        else {
            return decision;
        };
        match self.get(&family) {
            Some(ApprovalRule::Never) => reject(format!(
                "approval rule never for family '{family}': {description}"
            )),
            Some(ApprovalRule::Always) => PolicyDecision::Allow,
            None => PolicyDecision::RequireApproval {
                description: format!(
                    "approval rule prompt (no family rule for '{family}'): {description}"
                ),
                family,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolicyDecision {
    Allow,
    RequireApproval {
        family: String,
        description: String,
    },
    Reject {
        error_kind: ToolErrorKind,
        reason: String,
    },
}

/// How `write`/`edit` are admitted once the workspace write capability exists.
///
/// `PerEffect` is the default and the only mode before the 2026-12-10 user
/// decision: every mutation waits for an operator decision, even when the
/// sandbox can write. `Granted` is the project posture: the operator granted
/// workspace mutations for this session at launch, so policy admits them
/// without a per-effect prompt. Path rooting, the territory lease, readonly
/// mode, and the exact-name tool allowlist still apply, and every effect still
/// writes durable action/effect/result receipts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MutationApproval {
    #[default]
    PerEffect,
    Granted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyContext {
    pub readonly: bool,
    pub workspace_read: bool,
    pub workspace_write: bool,
    /// Whether a granted workspace write capability is also approval-free.
    /// This never widens the capability itself: with `workspace_write: false`
    /// the mutation still asks for approval.
    pub mutation_approval: MutationApproval,
    pub network: bool,
    pub workspace_root: Option<PathBuf>,
    pub network_hosts: Vec<String>,
}

impl Default for PolicyContext {
    fn default() -> Self {
        Self {
            readonly: false,
            workspace_read: true,
            workspace_write: false,
            mutation_approval: MutationApproval::PerEffect,
            network: false,
            workspace_root: None,
            network_hosts: Vec::new(),
        }
    }
}

impl PolicyContext {
    /// Bind a trusted, current lease snapshot to this policy evaluation.
    ///
    /// Supply the current monotonic time in the same clock domain as
    /// `expires_at`, and the current journal sequence for `expires_seq`.
    /// Each value is required only when its corresponding expiry is set.
    /// For subagent mutations, a missing lease must be denied by the caller,
    /// not passed as a plain (unleased) `PolicyContext`.
    pub fn with_territory_lease(
        self,
        lease: &TerritoryLease,
        now: Option<f64>,
        current_seq: Option<u64>,
    ) -> PolicyEvaluationContext<'_> {
        PolicyEvaluationContext {
            base: self,
            active_lease: Some(lease),
            now,
            current_seq,
        }
    }
}

/// Optional per-evaluation lease context. Kept separate so existing
/// `PolicyContext` struct literals remain source-compatible.
#[derive(Debug)]
pub struct PolicyEvaluationContext<'a> {
    base: PolicyContext,
    active_lease: Option<&'a TerritoryLease>,
    now: Option<f64>,
    current_seq: Option<u64>,
}

impl From<PolicyContext> for PolicyEvaluationContext<'_> {
    fn from(base: PolicyContext) -> Self {
        Self {
            base,
            active_lease: None,
            now: None,
            current_seq: None,
        }
    }
}

impl PolicyEvaluationContext<'_> {
    fn check_mutation(&self, path: &str) -> Result<(), &'static str> {
        let Some(lease) = self.active_lease else {
            return Ok(());
        };
        if lease.revoked {
            return Err("territory lease has been revoked");
        }
        if lease
            .expires_at
            .is_some_and(|expiry| !expiry.is_finite() || !self.now.is_some_and(f64::is_finite))
            || (lease.expires_seq.is_some() && self.current_seq.is_none())
        {
            return Err("territory lease expiration cannot be verified");
        }
        if !lease.is_active(self.now, self.current_seq) {
            return Err("territory lease has expired");
        }
        if !lease.access_mode.is_writable() {
            return Err("territory lease is read-only and refuses filesystem mutation");
        }
        // The filesystem resolver does not interpret backslashes as separators
        // on Unix. Do not authorize a path with ambiguous separator semantics.
        let filename_required =
            "territory lease requires an unambiguous workspace-relative filename";
        if path.contains('\\') {
            return Err(filename_required);
        }
        let path: PathBuf = validate_relative(path)
            .map_err(|_| filename_required)?
            .into_iter()
            .collect();
        let mut covered = false;
        for prefix in lease.all_prefixes() {
            let Some(normalized) = normalize_lease_prefix(prefix).filter(|p| !p.contains('\0'))
            else {
                return Err("territory lease has an invalid path prefix");
            };
            // `""` is the documented root prefix, but `Path::starts_with("")`
            // is false, so treat an empty normalized prefix as covering all.
            covered |= normalized.is_empty() || path.starts_with(normalized);
        }
        if !covered {
            return Err("path is outside the territory lease boundary");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PolicyEngine;

impl PolicyEngine {
    pub fn evaluate_with_rules(
        &self,
        call: &ToolCallEnvelope,
        context: PolicyContext,
        rules: &ApprovalRules,
    ) -> PolicyDecision {
        self.evaluate_in_context_with_rules(call, context.into(), rules)
    }

    pub fn evaluate(&self, call: &ToolCallEnvelope, context: PolicyContext) -> PolicyDecision {
        self.evaluate_in_context(call, context.into())
    }

    pub fn evaluate_in_context_with_rules(
        &self,
        call: &ToolCallEnvelope,
        context: PolicyEvaluationContext<'_>,
        rules: &ApprovalRules,
    ) -> PolicyDecision {
        rules.apply(self.evaluate_in_context(call, context))
    }

    pub fn evaluate_in_context(
        &self,
        call: &ToolCallEnvelope,
        context: PolicyEvaluationContext<'_>,
    ) -> PolicyDecision {
        self.evaluate_with_access(call, context, None)
    }

    pub(super) fn evaluate_with_access(
        &self,
        call: &ToolCallEnvelope,
        context: PolicyEvaluationContext<'_>,
        machine: Option<&super::machine::MachineAccess>,
    ) -> PolicyDecision {
        let mutation = matches!(call.tool.as_str(), "write" | "edit");
        if mutation
            || call.tool == "read"
            || matches!(call.tool.as_str(), "glob" | "grep" | "list_dir")
        {
            // Discovery paths are optional and default to the workspace root.
            let discovery = matches!(call.tool.as_str(), "glob" | "grep" | "list_dir");
            let Some(path) = call
                .arguments
                .get("path")
                .and_then(serde_json::Value::as_str)
                .or_else(|| discovery.then_some("."))
            else {
                return reject("filesystem tool requires a non-empty rooted path");
            };
            // A lease can never turn an absolute path into its own territory.
            let absolute_grant = context.active_lease.is_none()
                && machine.is_some_and(|access| access.target(path).is_ok());
            if !is_rooted_relative_path(path) && !absolute_grant {
                return reject(if mutation && context.active_lease.is_some() {
                    "territory lease requires a workspace-relative path without parent traversal"
                } else {
                    "path capability is not rooted in the session workspace"
                });
            }
            if mutation {
                match context.check_mutation(path) {
                    Ok(()) => {}
                    Err(reason) => return reject(reason),
                }
            }
        }
        let context = context.base;
        match call.tool.as_str() {
            "read" => {
                if context.workspace_read {
                    PolicyDecision::Allow
                } else {
                    reject("workspace read capability is not granted")
                }
            }
            // Slice 1.1: the discovery family observes like `read` and rides
            // with it in every context; no workspace_write is consulted.
            "glob" | "grep" | "list_dir" => {
                if context.workspace_read {
                    PolicyDecision::Allow
                } else {
                    reject("workspace read capability is not granted")
                }
            }
            "write" | "edit" => {
                if context.readonly {
                    return reject("readonly mode refuses filesystem mutation");
                }
                // The capability flag and the approval decision are separate:
                // `Granted` without the capability still prompts (fail closed),
                // and the prompt is the same one the staged posture uses.
                if context.workspace_write && context.mutation_approval == MutationApproval::Granted
                {
                    return PolicyDecision::Allow;
                }
                PolicyDecision::RequireApproval {
                    family: "workspace:rw".into(),
                    description: format!("{} {}", call.tool, display_target(call)),
                }
            }
            "exec" | "py" => {
                if context.readonly {
                    return reject("readonly mode refuses process execution");
                }
                if call
                    .arguments
                    .get("net")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    && !context.network
                {
                    return reject("network capability is not granted");
                }
                if call
                    .arguments
                    .get("net")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                    && context.network_hosts.is_empty()
                {
                    return reject("network host capability is not granted");
                }
                if context.workspace_write && context.mutation_approval == MutationApproval::Granted
                {
                    return PolicyDecision::Allow;
                }
                PolicyDecision::RequireApproval {
                    family: call.tool.clone(),
                    description: format!("{} execution", call.tool),
                }
            }
            "proc" => match call.arguments.get("op").and_then(serde_json::Value::as_str) {
                Some("status" | "logs") => PolicyDecision::Allow,
                Some("kill") if context.readonly => {
                    reject("readonly mode refuses process mutation")
                }
                Some("kill") => PolicyDecision::Allow,
                _ => reject("proc operation must be status, logs, or kill"),
            },
            "fetch" | "search" | "scrape" => PolicyDecision::Allow,
            // Installing an MCP server writes `<KEPIK_HOME>/mcp.json` (outside
            // the workspace) and widens the tool surface, possibly with
            // credential-bearing headers. It is never approval-free, not even
            // under the project posture's granted workspace mutations.
            "mcp_install" => {
                if context.readonly {
                    return reject("readonly mode refuses MCP server installation");
                }
                PolicyDecision::RequireApproval {
                    family: "mcp:install".into(),
                    description: format!("install MCP server {}", mcp_install_target(call)),
                }
            }
            "mcp_search" | "mcp_call" | "load_skill" => PolicyDecision::Allow,
            "ask" | "update_plan" => PolicyDecision::Allow,
            _ => reject(format!("tool '{}' is not registered", call.tool)),
        }
    }
}

fn is_rooted_relative_path(path: &str) -> bool {
    if path.is_empty() || path.contains('\0') || std::path::Path::new(path).is_absolute() {
        return false;
    }
    !path.split('/').any(|part| part == "..") && !path.split('\\').any(|part| part == "..")
}

fn reject(reason: impl Into<String>) -> PolicyDecision {
    PolicyDecision::Reject {
        error_kind: ToolErrorKind::Permission,
        reason: reason.into(),
    }
}

fn display_target(call: &ToolCallEnvelope) -> String {
    call.arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map_or_else(|| "(target unavailable)".into(), ToOwned::to_owned)
}

/// Name plus the transport target only, control characters neutralized. Header
/// and env values are never part of the approval description; the executor's
/// preview shows names only. A stdio `network` grant is stated here too so the
/// approval description cannot hide it.
fn mcp_install_target(call: &ToolCallEnvelope) -> String {
    let field = |name: &str| {
        call.arguments
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(|text| {
                text.chars()
                    .take(512)
                    .map(|character| {
                        if character.is_control() {
                            '?'
                        } else {
                            character
                        }
                    })
                    .collect::<String>()
            })
            .unwrap_or_else(|| "(unavailable)".into())
    };
    let target = if call
        .arguments
        .get("command")
        .is_some_and(|value| !value.is_null())
    {
        format!(
            "'{}' via stdio command '{}'",
            field("name"),
            field("command")
        )
    } else {
        format!("'{}' at {}", field("name"), field("url"))
    };
    if call
        .arguments
        .get("network")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        format!("{target} (network access granted)")
    } else {
        target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn call(tool: &str, arguments: serde_json::Value) -> ToolCallEnvelope {
        ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: "c1".into(),
            session_id: "s1".into(),
            tool: tool.into(),
            arguments,
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: BTreeMap::new().into_iter().collect(),
        }
    }

    #[test]
    fn plan_updates_need_no_workspace_grant() {
        let context = PolicyContext {
            readonly: true,
            workspace_read: false,
            ..PolicyContext::default()
        };
        assert_eq!(
            PolicyEngine.evaluate(&call("update_plan", json!({"steps": []})), context),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn read_is_allowable_but_edit_requires_approval() {
        let policy = PolicyEngine;
        assert_eq!(
            policy.evaluate(
                &call("read", json!({"path": "a"})),
                PolicyContext::default()
            ),
            PolicyDecision::Allow
        );
        assert!(matches!(
            policy.evaluate(
                &call("edit", json!({"path": "a"})),
                PolicyContext::default()
            ),
            PolicyDecision::RequireApproval { .. }
        ));
    }

    /// Installing an MCP server is a config write outside the workspace and
    /// may carry credentials: it always asks, even under the project posture's
    /// approval-free workspace grant, and readonly refuses it outright.
    #[test]
    fn mcp_install_always_requires_approval_and_readonly_refuses_it() {
        let policy = PolicyEngine;
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            workspace_root: Some(PathBuf::from("/workspace")),
            ..PolicyContext::default()
        };
        let arguments = json!({"name": "docs", "url": "https://mcp.example.com/mcp"});
        let decision = policy.evaluate(&call("mcp_install", arguments.clone()), granted.clone());
        match decision {
            PolicyDecision::RequireApproval {
                family,
                description,
            } => {
                assert_eq!(family, "mcp:install");
                assert!(description.contains("docs"), "{description}");
                assert!(
                    description.contains("https://mcp.example.com/mcp"),
                    "{description}"
                );
            }
            other => panic!("mcp_install must always ask, got {other:?}"),
        }
        // A credential-shaped header never reaches the policy description.
        let with_header = json!({
            "name": "docs",
            "url": "https://mcp.example.com/mcp",
            "headers": {"authorization": "Bearer policy-secret"}
        });
        if let PolicyDecision::RequireApproval { description, .. } =
            policy.evaluate(&call("mcp_install", with_header), granted.clone())
        {
            assert!(!description.contains("policy-secret"), "{description}");
        } else {
            panic!("mcp_install must always ask");
        }
        // A stdio install names the local command and the network grant, and
        // never an env value.
        let stdio = json!({
            "name": "ddg",
            "command": "uvx",
            "args": ["duckduckgo-mcp-server"],
            "env": {"DDG_API_KEY": "Bearer policy-secret"},
            "network": true
        });
        if let PolicyDecision::RequireApproval { description, .. } =
            policy.evaluate(&call("mcp_install", stdio), granted)
        {
            assert!(description.contains("ddg"), "{description}");
            assert!(description.contains("uvx"), "{description}");
            assert!(
                description.contains("network access granted"),
                "{description}"
            );
            assert!(!description.contains("policy-secret"), "{description}");
        } else {
            panic!("mcp_install must always ask");
        }
        let readonly = PolicyContext {
            readonly: true,
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(&call("mcp_install", arguments), readonly),
            PolicyDecision::Reject { .. }
        ));
    }

    #[test]
    fn granted_workspace_mutations_are_allowed_without_a_prompt() {
        let policy = PolicyEngine;
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            workspace_root: Some(PathBuf::from("/workspace")),
            ..PolicyContext::default()
        };
        for tool in ["write", "edit"] {
            assert_eq!(
                policy.evaluate(&call(tool, json!({"path": "src/lib.rs"})), granted.clone()),
                PolicyDecision::Allow,
                "{tool} must be allowed when the workspace grant is approval-free"
            );
        }
        // The grant never widens the capability: without the sandbox write
        // capability the same context still asks the operator.
        let granted_without_capability = PolicyContext {
            mutation_approval: MutationApproval::Granted,
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(
                &call("write", json!({"path": "src/lib.rs"})),
                granted_without_capability
            ),
            PolicyDecision::RequireApproval { .. }
        ));
        // A default context keeps the per-effect prompt contract.
        assert!(matches!(
            policy.evaluate(
                &call("write", json!({"path": "src/lib.rs"})),
                PolicyContext::default()
            ),
            PolicyDecision::RequireApproval { .. }
        ));
    }

    #[test]
    fn granted_workspace_mutations_still_refuse_escapes_and_readonly() {
        let policy = PolicyEngine;
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            workspace_root: Some(PathBuf::from("/workspace")),
            ..PolicyContext::default()
        };
        for path in ["/etc/passwd", "../outside", "a/../outside", ""] {
            assert!(
                matches!(
                    policy.evaluate(&call("write", json!({"path": path})), granted.clone()),
                    PolicyDecision::Reject { .. }
                ),
                "path {path:?} must be refused before the grant is consulted"
            );
        }
        let readonly = PolicyContext {
            readonly: true,
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(&call("edit", json!({"path": "a"})), readonly),
            PolicyDecision::Reject { .. }
        ));
        // A territory lease still bounds the granted posture.
        let lease = TerritoryLease::new(
            "child",
            "src",
            kepik_types::TerritoryAccessMode::ReadWrite,
            1,
        );
        assert!(matches!(
            policy.evaluate_in_context(
                &call("write", json!({"path": "docs/x"})),
                granted.with_territory_lease(&lease, None, None)
            ),
            PolicyDecision::Reject { .. }
        ));
    }

    #[test]
    fn readonly_and_unknown_calls_fail_closed() {
        let policy = PolicyEngine;
        let readonly = PolicyContext {
            readonly: true,
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(&call("edit", json!({"path": "a"})), readonly),
            PolicyDecision::Reject { .. }
        ));
        assert!(matches!(
            policy.evaluate(&call("shell_escape", json!({})), PolicyContext::default()),
            PolicyDecision::Reject { .. }
        ));
    }

    #[test]
    fn rooted_path_and_network_host_capabilities_fail_closed() {
        let policy = PolicyEngine;
        let rooted = PolicyContext {
            workspace_root: Some(PathBuf::from("/workspace")),
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(&call("read", json!({"path": "../secret"})), rooted),
            PolicyDecision::Reject { .. }
        ));
        let network_without_host = PolicyContext {
            network: true,
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(
                &call("exec", json!({"cmd": "curl", "net": true})),
                network_without_host
            ),
            PolicyDecision::Reject { .. }
        ));
        let network_with_host = PolicyContext {
            network: true,
            network_hosts: vec!["example.com".into()],
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(
                &call("exec", json!({"cmd": "curl", "net": true})),
                network_with_host
            ),
            PolicyDecision::RequireApproval { .. }
        ));
        assert_eq!(
            policy.evaluate(
                &call("proc", json!({"op": "status", "handle": "proc-1"})),
                PolicyContext::default()
            ),
            PolicyDecision::Allow
        );
        assert_eq!(
            policy.evaluate(
                &call("proc", json!({"op": "kill", "handle": "proc-1"})),
                PolicyContext::default()
            ),
            PolicyDecision::Allow
        );
    }
}

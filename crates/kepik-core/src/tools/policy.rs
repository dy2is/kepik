use super::capability::validate_relative;
use super::model::{ToolCallEnvelope, ToolErrorKind};
use crate::storage::redaction::redact_text_full;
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
                if cfg!(windows)
                    && context.active_lease.is_none()
                    && machine.is_some_and(|access| access.excludes_windows_drive(path))
                {
                    return reject(format!(
                        "This drive is outside the session file grant. {}",
                        super::machine::WINDOWS_ABSOLUTE_FILE_SCOPE
                    ));
                }
                if machine.is_some()
                    && context.active_lease.is_none()
                    && std::path::Path::new(path).is_absolute()
                {
                    // Explain the failed machine grant without looking up or
                    // revealing anything about the target on disk.
                    return reject(super::machine::MACHINE_PATH_GUIDANCE);
                }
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
                if let Some((cmd, reason)) = call
                    .arguments
                    .get("cmd")
                    .or_else(|| call.arguments.get("command"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(|cmd| {
                        irreversible_destructive_command_reason(cmd).map(|reason| (cmd, reason))
                    })
                {
                    return PolicyDecision::RequireApproval {
                        family: "exec:destructive".into(),
                        description: format!(
                            "Irreversible action ({reason}): {}",
                            truncate_preview(&redact_text_full(cmd), 140)
                        ),
                    };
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
    use std::path::Component;
    // On Windows `/etc`, `\dir` and `C:file` are not `is_absolute`, yet leave the workspace.
    if path.is_empty()
        || path.contains('\0')
        || std::path::Path::new(path)
            .components()
            .any(|part| matches!(part, Component::RootDir | Component::Prefix(_)))
    {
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

const MAX_COMMAND_UNWRAP_DEPTH: usize = 6;

const ANDROID_UNINSTALL_REASON: &str =
    "uninstalling an Android app can permanently wipe internal and external app data";
const ANDROID_CLEAR_REASON: &str =
    "clearing an Android app permanently wipes all its local data and accounts";
const FASTBOOT_DESTRUCTIVE_REASON: &str = "flashing or erasing device partitions is irreversible";
const DEVICE_SECURITY_SETTINGS_REASON: &str = "modifying device security or verification settings";
const OS_SECURITY_SETTINGS_REASON: &str =
    "modifying OS boot, registry, or antivirus security settings";
const DISK_ERASE_REASON: &str = "irreversible disk or secure-erase operation";
const OUTSIDE_WORKSPACE_DELETE_REASON: &str = "recursive forced deletion outside workspace";
const GIT_FORCE_PUSH_REASON: &str = "force-pushing rewrites remote git history";
const GIT_HARD_RESET_REASON: &str = "hard reset discards uncommitted changes permanently";
const GIT_CLEAN_REASON: &str = "git clean permanently deletes untracked files";

const SENSITIVE_ANDROID_SETTINGS: &[&str] = &[
    "verifier_verify_adb_installs",
    "package_verifier_enable",
    "adb_install_need_confirm",
    "install_non_market_apps",
    "development_settings_enabled",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellQuote {
    Single,
    Double,
}

/// Return a human-readable explanation if `cmd` invokes a genuinely irreversible
/// or high-blast-radius destructive action that must always require explicit
/// operator confirmation (even in approval-free project or machine postures).
pub fn irreversible_destructive_command_reason(cmd: &str) -> Option<&'static str> {
    inspect_command_str(cmd, 0)
}

fn inspect_command_str(cmd: &str, depth: usize) -> Option<&'static str> {
    if depth >= MAX_COMMAND_UNWRAP_DEPTH {
        return None;
    }
    for statement in split_shell_statements(cmd) {
        let tokens = tokenize_statement(statement);
        if tokens.is_empty() {
            continue;
        }
        if let Some(reason) = inspect_tokens(&tokens, depth) {
            return Some(reason);
        }
    }
    None
}

fn split_shell_statements(cmd: &str) -> Vec<&str> {
    let mut statements = Vec::new();
    let mut chars = cmd.char_indices().peekable();
    let mut start = 0usize;
    let mut quote: Option<ShellQuote> = None;
    let mut prev_was_space_or_start = true;

    while let Some((idx, ch)) = chars.next() {
        match quote {
            Some(ShellQuote::Single) => {
                if ch == '\'' {
                    quote = None;
                }
                prev_was_space_or_start = false;
            }
            Some(ShellQuote::Double) => {
                if matches!(ch, '\\' | '`')
                    && chars
                        .peek()
                        .is_some_and(|&(_, next_ch)| matches!(next_ch, '"' | '\\' | '`'))
                {
                    chars.next();
                } else if ch == '"' {
                    quote = None;
                }
                prev_was_space_or_start = false;
            }
            None => match ch {
                '\'' => {
                    quote = Some(ShellQuote::Single);
                    prev_was_space_or_start = false;
                }
                '"' => {
                    quote = Some(ShellQuote::Double);
                    prev_was_space_or_start = false;
                }
                '#' if prev_was_space_or_start => {
                    let slice = cmd[start..idx].trim();
                    if !slice.is_empty() {
                        statements.push(slice);
                    }
                    start = idx + '#'.len_utf8();
                    for (end_idx, c) in chars.by_ref() {
                        start = end_idx + c.len_utf8();
                        if c == '\n' || c == '\r' {
                            break;
                        }
                    }
                    prev_was_space_or_start = true;
                }
                ';' | '\n' | '\r' => {
                    let slice = cmd[start..idx].trim();
                    if !slice.is_empty() {
                        statements.push(slice);
                    }
                    start = idx + ch.len_utf8();
                    prev_was_space_or_start = true;
                }
                '|' => {
                    let slice = cmd[start..idx].trim();
                    if !slice.is_empty() {
                        statements.push(slice);
                    }
                    if let Some(&(next_idx, '|')) = chars.peek() {
                        chars.next();
                        start = next_idx + '|'.len_utf8();
                    } else {
                        start = idx + '|'.len_utf8();
                    }
                    prev_was_space_or_start = true;
                }
                '&' => {
                    if let Some(&(next_idx, '&')) = chars.peek() {
                        let slice = cmd[start..idx].trim();
                        if !slice.is_empty() {
                            statements.push(slice);
                        }
                        chars.next();
                        start = next_idx + '&'.len_utf8();
                        prev_was_space_or_start = true;
                    } else {
                        prev_was_space_or_start = false;
                    }
                }
                _ => {
                    prev_was_space_or_start = ch.is_whitespace();
                }
            },
        }
    }

    if start < cmd.len() {
        let slice = cmd[start..].trim();
        if !slice.is_empty() {
            statements.push(slice);
        }
    }
    statements
}

fn tokenize_statement(statement: &str) -> Vec<String> {
    let mut trimmed = statement.trim();
    loop {
        if let Some(inner) = trimmed.strip_prefix('(') {
            trimmed = inner.strip_suffix(')').unwrap_or(inner).trim();
        } else if let Some(inner) = trimmed.strip_prefix('{') {
            trimmed = inner.strip_suffix('}').unwrap_or(inner).trim();
        } else {
            break;
        }
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<ShellQuote> = None;
    let mut chars = trimmed.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(ShellQuote::Single) => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some(ShellQuote::Double) => {
                if matches!(ch, '\\' | '`')
                    && chars
                        .peek()
                        .is_some_and(|&next_ch| matches!(next_ch, '"' | '\\' | '`'))
                {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                } else if ch == '"' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' => quote = Some(ShellQuote::Single),
                '"' => quote = Some(ShellQuote::Double),
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(ch),
            },
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn canonical_program_name(token: &str) -> String {
    let base = token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(token)
        .to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".ps1", ".com"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            return stripped.to_owned();
        }
    }
    base
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn inspect_tokens(tokens: &[String], depth: usize) -> Option<&'static str> {
    if depth >= MAX_COMMAND_UNWRAP_DEPTH || tokens.is_empty() {
        return None;
    }

    // Skip leading env assignments (`FOO=bar cmd ...`) and PowerShell call operator (`& cmd ...`).
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if tok == "&" || is_env_assignment(tok) {
            idx += 1;
        } else {
            break;
        }
    }
    let slice = tokens.get(idx..)?;
    if slice.is_empty() {
        return None;
    }

    let prog = canonical_program_name(&slice[0]);
    let args = &slice[1..];

    // Transparent wrappers and subshell/device-shell launchers.
    match prog.as_str() {
        "sudo" | "doas" => {
            return skip_wrapper_args(
                args,
                &["-u", "-g", "-C", "-D", "-h", "-p", "-r", "-t", "-U"],
            )
            .and_then(|inner| inspect_tokens(inner, depth + 1));
        }
        "env" => {
            let mut i = 0;
            while i < args.len() {
                let a = args[i].as_str();
                if a == "--" {
                    i += 1;
                    break;
                }
                if matches!(a, "-u" | "-C" | "-S" | "--unset" | "--chdir") {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') || is_env_assignment(a) {
                    i += 1;
                    continue;
                }
                break;
            }
            return args
                .get(i..)
                .and_then(|rest| inspect_tokens(rest, depth + 1));
        }
        "nohup" | "command" | "builtin" | "time" => {
            return skip_wrapper_args(args, &[]).and_then(|inner| inspect_tokens(inner, depth + 1));
        }
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "fish" | "su" => {
            return inspect_posix_shell_wrapper(args, depth + 1);
        }
        "powershell" | "pwsh" => {
            return inspect_powershell_wrapper(args, depth + 1);
        }
        "wsl" => {
            return inspect_wsl_wrapper(args, depth + 1);
        }
        "adb" => {
            return inspect_adb(args, depth + 1);
        }
        "cmd" => {
            if let Some(reason) = inspect_windows_cmd_wrapper(args, depth + 1) {
                return Some(reason);
            }
            return inspect_android_cmd(args);
        }
        _ => {}
    }

    match prog.as_str() {
        // 1. Android / mobile device package uninstall, data wipe, or fastboot erase/flash.
        "pm" => inspect_pm(args),
        "fastboot" => inspect_fastboot(args),
        // 2. Device / OS security tampering.
        "settings" => inspect_android_settings(args),
        "bcdedit" => (!is_bcdedit_query(&slice[0], args)).then_some(OS_SECURITY_SETTINGS_REASON),
        "set-mppreference" | "add-mppreference" => Some(OS_SECURITY_SETTINGS_REASON),
        "reg" => args
            .first()
            .is_some_and(|sub| sub.eq_ignore_ascii_case("delete"))
            .then_some(OS_SECURITY_SETTINGS_REASON),
        // 3. Irreversible disk / secure-erase operations.
        p if matches!(
            p,
            "format" | "diskpart" | "fdisk" | "sdelete" | "sdelete64" | "shred" | "mkfs"
        ) || p.starts_with("mkfs.") =>
        {
            Some(DISK_ERASE_REASON)
        }
        "cipher" => args
            .iter()
            .any(|arg| {
                let lower = arg.to_ascii_lowercase();
                lower == "/w" || lower.starts_with("/w:")
            })
            .then_some(DISK_ERASE_REASON),
        "dd" => args
            .iter()
            .any(|arg| {
                arg.starts_with("of=/dev/") || arg.to_ascii_lowercase().starts_with("of=\\\\.\\")
            })
            .then_some(DISK_ERASE_REASON),
        // 3b. Recursive forced deletion outside workspace.
        "rm" | "remove-item" | "ri" | "del" => inspect_recursive_delete(&prog, args),
        // 4. Irreversible git history / remote destruction.
        "git" => inspect_git(args),
        // A PowerShell block or assignment can put a second invocation
        // behind a pipeline stage without starting a new shell statement.
        // Its argument boundaries are ambiguous, so keep the prompt.
        _ if args.windows(2).any(|pair| {
            matches!(pair[0].as_str(), "{" | "&" | "=")
                && canonical_program_name(&pair[1]) == "bcdedit"
        }) =>
        {
            Some(OS_SECURITY_SETTINGS_REASON)
        }
        _ => None,
    }
}

fn skip_wrapper_args<'a>(args: &'a [String], value_flags: &[&str]) -> Option<&'a [String]> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if value_flags.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    args.get(i..).filter(|rest| !rest.is_empty())
}

fn inspect_posix_shell_wrapper(args: &[String], depth: usize) -> Option<&'static str> {
    for (i, arg) in args.iter().enumerate() {
        let a = arg.as_str();
        if a == "--" {
            break;
        }
        if let Some(inline) = a.strip_prefix("--command=") {
            return inspect_command_str(inline, depth);
        }
        let is_c_flag = a == "-c"
            || a == "--command"
            || (a.starts_with('-')
                && !a.starts_with("--")
                && a.len() > 1
                && a[1..].chars().all(|c| c.is_ascii_alphabetic())
                && a[1..].ends_with('c'));
        if is_c_flag {
            return args
                .get(i + 1)
                .and_then(|inner| inspect_command_str(inner, depth));
        }
    }
    None
}

fn inspect_powershell_wrapper(args: &[String], depth: usize) -> Option<&'static str> {
    for (i, arg) in args.iter().enumerate() {
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "-c" | "-cmd" | "-command" | "--command") {
            let rest = args.get(i + 1..)?;
            if rest.is_empty() {
                return None;
            }
            if rest.len() == 1 {
                return inspect_command_str(&rest[0], depth);
            }
            if let Some(reason) = inspect_tokens(rest, depth) {
                return Some(reason);
            }
            if rest[0].chars().any(char::is_whitespace) {
                return inspect_command_str(&rest.join(" "), depth);
            }
            return None;
        }
    }
    None
}

fn inspect_wsl_wrapper(args: &[String], depth: usize) -> Option<&'static str> {
    let rest = if let Some(pos) = args.iter().position(|arg| arg == "--") {
        args.get(pos + 1..)?
    } else {
        let mut i = 0;
        while i < args.len() {
            let a = args[i].as_str();
            if a == "-e" || a == "--exec" {
                i += 1;
                break;
            }
            if matches!(
                a,
                "-d" | "--distribution" | "-u" | "--user" | "--cd" | "--shell-type"
            ) {
                i += 2;
                continue;
            }
            if a == "--system" {
                i += 1;
                continue;
            }
            if a.starts_with('-') {
                return None;
            }
            break;
        }
        args.get(i..)?
    };
    if rest.is_empty() {
        return None;
    }
    if rest.len() == 1 && rest[0].chars().any(char::is_whitespace) {
        return inspect_command_str(&rest[0], depth);
    }
    inspect_tokens(rest, depth)
}

fn inspect_adb(args: &[String], depth: usize) -> Option<&'static str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "-s" | "-t" | "-H" | "-P" | "-L" | "--one-device") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    let subcmd = args.get(i)?.to_ascii_lowercase();
    let sub_args = args.get(i + 1..)?;
    match subcmd.as_str() {
        "uninstall" => Some(ANDROID_UNINSTALL_REASON),
        "shell" => {
            let mut j = 0;
            while j < sub_args.len() {
                let a = sub_args[j].as_str();
                if a == "-e" {
                    j += 2;
                    continue;
                }
                if matches!(a, "-n" | "-T" | "-t" | "-x") {
                    j += 1;
                    continue;
                }
                break;
            }
            let rest = sub_args.get(j..)?;
            if rest.is_empty() {
                return None;
            }
            if rest.len() == 1 {
                return inspect_command_str(&rest[0], depth);
            }
            if let Some(reason) = inspect_tokens(rest, depth) {
                return Some(reason);
            }
            if rest[0].chars().any(char::is_whitespace) {
                return inspect_command_str(&rest.join(" "), depth);
            }
            None
        }
        _ => None,
    }
}

fn inspect_windows_cmd_wrapper(args: &[String], depth: usize) -> Option<&'static str> {
    for (i, arg) in args.iter().enumerate() {
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "/c" | "/k") {
            let rest = args.get(i + 1..)?;
            if rest.is_empty() {
                return None;
            }
            if rest.len() == 1 {
                return inspect_command_str(&rest[0], depth);
            }
            if let Some(reason) = inspect_tokens(rest, depth) {
                return Some(reason);
            }
            if rest[0].chars().any(char::is_whitespace) {
                return inspect_command_str(&rest.join(" "), depth);
            }
            return None;
        }
    }
    None
}

fn inspect_android_cmd(args: &[String]) -> Option<&'static str> {
    let service = args.first()?.to_ascii_lowercase();
    if service != "package" {
        return None;
    }
    let action = args.get(1)?.to_ascii_lowercase();
    match action.as_str() {
        "uninstall" => Some(ANDROID_UNINSTALL_REASON),
        "clear" => Some(ANDROID_CLEAR_REASON),
        _ => None,
    }
}

fn inspect_pm(args: &[String]) -> Option<&'static str> {
    let action = args
        .iter()
        .find(|arg| !arg.starts_with('-'))?
        .to_ascii_lowercase();
    match action.as_str() {
        "uninstall" => Some(ANDROID_UNINSTALL_REASON),
        "clear" => Some(ANDROID_CLEAR_REASON),
        _ => None,
    }
}

fn inspect_fastboot(args: &[String]) -> Option<&'static str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "-s" | "-i" | "-c" | "-S" | "-b" | "-n" | "--slot") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    let subcmd = args.get(i)?.to_ascii_lowercase();
    match subcmd.as_str() {
        s if matches!(s, "erase" | "flash" | "flashall" | "format") || s.starts_with("format:") => {
            Some(FASTBOOT_DESTRUCTIVE_REASON)
        }
        "oem" | "flashing" => {
            let next = args.get(i + 1)?.to_ascii_lowercase();
            (next == "unlock" || next.starts_with("unlock_") || next.starts_with("unlock-"))
                .then_some(FASTBOOT_DESTRUCTIVE_REASON)
        }
        _ => None,
    }
}

fn inspect_android_settings(args: &[String]) -> Option<&'static str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--user" {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    let op = args.get(i)?;
    if !op.eq_ignore_ascii_case("put") {
        return None;
    }
    args[i + 1..]
        .iter()
        .any(|arg| {
            let lower = arg.to_ascii_lowercase();
            SENSITIVE_ANDROID_SETTINGS.contains(&lower.as_str())
        })
        .then_some(DEVICE_SECURITY_SETTINGS_REASON)
}

/// Recognize a complete, literal query for this invocation only. The caller
/// still inspects every other statement and pipeline stage.
/// <https://learn.microsoft.com/windows-hardware/drivers/devtest/bcdedit--enum>
fn is_bcdedit_query(program: &str, args: &[String]) -> bool {
    let literal_path = |path: &str| {
        !path.starts_with(['/', '-', ' '])
            && !path.starts_with(r"\\")
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ._-/\\:".contains(&b))
    };
    // canonical_program_name also strips script extensions. A script named
    // bcdedit.ps1 does not have the same contract as the Windows utility.
    let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
    if !(literal_path(program)
        && (name.eq_ignore_ascii_case("bcdedit") || name.eq_ignore_ascii_case("bcdedit.exe")))
    {
        return false;
    }
    let args = match args {
        [rest @ .., merge] if merge == "2>&1" => rest,
        _ => args,
    };
    match args {
        [] => return true, // Defaults to /enum active.
        [flag] if flag == "/?" || flag.eq_ignore_ascii_case("/v") => return true,
        [help, topic] if help == "/?" => return topic.bytes().all(|b| b.is_ascii_alphabetic()),
        _ => {}
    }
    let args = match args {
        [store, path, rest @ ..] if store.eq_ignore_ascii_case("/store") => {
            // Only static file names are unambiguous in a shell command.
            if !literal_path(path) {
                return false;
            }
            rest
        }
        _ => args,
    };
    let [operation, rest @ ..] = args else {
        return false;
    };
    if !operation.eq_ignore_ascii_case("/enum") {
        return false;
    }
    let selector = match rest {
        [selector @ .., verbose] if verbose.eq_ignore_ascii_case("/v") => selector,
        _ => rest,
    };
    match selector {
        [] => true,
        [value] => {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "active"
                    | "firmware"
                    | "bootapp"
                    | "bootmgr"
                    | "osloader"
                    | "resume"
                    | "inherit"
                    | "all"
                    | "{default}"
                    | "{current}"
                    | "{bootmgr}"
                    | "{fwbootmgr}"
                    | "{globalsettings}"
                    | "{bootloadersettings}"
                    | "{dbgsettings}"
                    | "{hypervisorsettings}"
                    | "{emssettings}"
                    | "{resumeloadersettings}"
                    | "{badmemory}"
                    | "{memdiag}"
                    | "{ramdiskoptions}"
                    | "{ntldr}"
            ) || (value.len() == 38
                && value.starts_with('{')
                && uuid::Uuid::parse_str(value).is_ok())
        }
        _ => false,
    }
}

fn inspect_recursive_delete(prog: &str, args: &[String]) -> Option<&'static str> {
    let mut has_recursive = false;
    let mut has_force = false;
    let mut targets: Vec<&str> = Vec::new();
    let mut after_double_dash = false;
    let mut skip_next_value = false;

    for arg in args {
        if skip_next_value {
            skip_next_value = false;
            continue;
        }
        if after_double_dash {
            targets.push(arg.as_str());
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            continue;
        }
        let lower = arg.to_ascii_lowercase();
        if lower == "--recursive" || lower == "-recurse" {
            has_recursive = true;
            continue;
        }
        if lower == "--force" || lower == "-force" {
            has_force = true;
            continue;
        }
        let inline_prefix_len = if lower.starts_with("-path:") {
            Some("-path:".len())
        } else if lower.starts_with("-literalpath:") {
            Some("-literalpath:".len())
        } else {
            None
        };
        if let Some(len) = inline_prefix_len {
            targets.push(&arg[len..]);
            continue;
        }
        if matches!(lower.as_str(), "-path" | "-literalpath") {
            continue;
        }
        if matches!(
            lower.as_str(),
            "-erroraction"
                | "-ea"
                | "-warningaction"
                | "-wa"
                | "-informationaction"
                | "-filter"
                | "-include"
                | "-exclude"
                | "-outvariable"
        ) {
            skip_next_value = true;
            continue;
        }
        if prog == "rm"
            && arg.starts_with('-')
            && !arg.starts_with("--")
            && arg.len() > 1
            && arg[1..]
                .chars()
                .all(|c| matches!(c, 'r' | 'R' | 'f' | 'v' | 'i' | 'I' | 'd'))
        {
            if arg[1..].contains(['r', 'R']) {
                has_recursive = true;
            }
            if arg[1..].contains('f') {
                has_force = true;
            }
            continue;
        }
        if lower == "-r" {
            has_recursive = true;
            continue;
        }
        if lower == "-f" {
            has_force = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        targets.push(arg.as_str());
    }

    (has_recursive
        && has_force
        && targets
            .iter()
            .any(|target| is_outside_workspace_target(target)))
    .then_some(OUTSIDE_WORKSPACE_DELETE_REASON)
}

fn is_outside_workspace_target(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.starts_with('~') {
        return true;
    }
    if trimmed.starts_with("$HOME") || trimmed.starts_with("${HOME}") {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if [
        "$env:userprofile",
        "$env:home",
        "$env:appdata",
        "$env:localappdata",
        "$env:programfiles",
        "$env:systemroot",
        "$env:windir",
        "%userprofile%",
        "%appdata%",
        "%localappdata%",
        "%systemroot%",
        "%windir%",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }
    trimmed.split(['/', '\\']).any(|part| part == "..")
}

fn inspect_git(args: &[String]) -> Option<&'static str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(
            a,
            "-C" | "-c"
                | "--git-dir"
                | "--work-tree"
                | "--namespace"
                | "--super-prefix"
                | "--config-env"
        ) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    let subcmd = args.get(i)?.to_ascii_lowercase();
    let sub_args = args.get(i + 1..)?;
    match subcmd.as_str() {
        "push" => {
            for arg in sub_args {
                if arg == "--" {
                    break;
                }
                if arg == "-f"
                    || arg == "--force"
                    || arg == "--force-with-lease"
                    || arg.starts_with("--force-with-lease=")
                    || arg == "--force-if-includes"
                {
                    return Some(GIT_FORCE_PUSH_REASON);
                }
            }
            None
        }
        "reset" => {
            for arg in sub_args {
                if arg == "--" {
                    break;
                }
                if arg == "--hard" {
                    return Some(GIT_HARD_RESET_REASON);
                }
            }
            None
        }
        "clean" => {
            for arg in sub_args {
                if arg == "--" {
                    break;
                }
                if arg == "--force"
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('f'))
                {
                    return Some(GIT_CLEAN_REASON);
                }
            }
            None
        }
        _ => None,
    }
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let take_len = max_chars.saturating_sub(3);
    let prefix: String = cleaned.chars().take(take_len).collect();
    format!("{prefix}...")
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

    #[test]
    fn protected_machine_paths_keep_the_denial_and_offer_actionable_guidance() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let access = crate::tools::machine::MachineAccess {
            // MachineAccess joins all normal components to a volume root.
            roots: vec![base.ancestors().last().unwrap().to_owned()],
            denied: vec![base.join("state")],
        };
        let path = base.join("state").join("secret.txt");
        let ctx = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            ..PolicyContext::default()
        };
        for tool in ["read", "write", "edit", "list_dir", "glob", "grep"] {
            let item = call(tool, json!({"path": path}));
            for (grant, machine) in [(Some(&access), true), (None, false)] {
                let PolicyDecision::Reject { error_kind, reason } =
                    PolicyEngine.evaluate_with_access(&item, ctx.clone().into(), grant)
                else {
                    panic!("protected path allowed for {tool} with machine grant {machine}");
                };
                assert_eq!(error_kind, ToolErrorKind::Permission);
                assert_eq!(reason.contains("outside protected state"), machine);
                assert!(!reason.contains("secret.txt"));
            }
        }
        assert!(!path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_machine_file_tools_explain_ungranted_drives_without_extending_access() {
        let access = crate::tools::machine::MachineAccess {
            roots: vec![PathBuf::from(r"C:\")],
            denied: vec![PathBuf::from(r"C:\protected")],
        };
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            ..PolicyContext::default()
        };
        let path = r"D:\samples\manual.txt";
        for tool in ["read", "list_dir", "glob", "grep", "write", "edit"] {
            let evaluate = |path: &str| {
                PolicyEngine.evaluate_with_access(
                    &call(tool, json!({"path": path})),
                    granted.clone().into(),
                    Some(&access),
                )
            };
            assert_eq!(evaluate(r"C:\work\file"), PolicyDecision::Allow);
            assert!(matches!(evaluate(path), PolicyDecision::Reject {
                error_kind: ToolErrorKind::Permission, reason
            } if reason.contains("local fixed drives") && reason.contains("mounted ISO")));
            assert!(
                matches!(evaluate(r"C:\protected\file"), PolicyDecision::Reject {
                error_kind: ToolErrorKind::Permission, reason
            } if !reason.contains("mounted ISO"))
            );
        }
        let read = call("read", json!({"path": path}));
        assert!(
            matches!(PolicyEngine.evaluate(&read, granted), PolicyDecision::Reject {
            error_kind: ToolErrorKind::Permission, reason
        } if !reason.contains("mounted ISO"))
        );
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
        #[cfg(windows)]
        for path in [r"\outside", "C:outside", r"C:\outside", r"\\host\share\x"] {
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

    #[test]
    fn destructive_approval_redacts_the_whole_command_before_truncation() {
        use crate::storage::redaction::{PATTERN_MARKER, SECRET_SPAN_MARKER};

        // The closing tag lies beyond the preview limit. Clipping first
        // would leave the beginning of the marked value in the prompt.
        let cmd = format!(
            "bcdedit /set description '[secret]{}[/secret] token={}'",
            "private".repeat(24),
            "x".repeat(32)
        );
        assert_eq!(
            PolicyEngine.evaluate(&call("exec", json!({"cmd": cmd})), PolicyContext::default()),
            PolicyDecision::RequireApproval {
                family: "exec:destructive".into(),
                description: format!(
                    "Irreversible action ({OS_SECURITY_SETTINGS_REASON}): bcdedit /set description '{SECRET_SPAN_MARKER} token={PATTERN_MARKER}'"
                ),
            }
        );
    }

    #[test]
    fn bcdedit_queries_use_ordinary_exec_policy() {
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            ..PolicyContext::default()
        };
        let diagnostic = concat!(
            "Get-Command 7z,7za,tar -ErrorAction SilentlyContinue | ",
            "Select-Object Name,Source | Format-Table -AutoSize; ",
            r"foreach ($p in 'C:\Program Files\7-Zip\7z.exe','C:\Program Files (x86)\7-Zip\7z.exe') ",
            r#"{ if (Test-Path $p) { "found: $p" } }; "---bcd---"; "#,
            "bcdedit /enum '{bootmgr}' 2>&1 | Select-Object -First 20",
        );
        for cmd in [
            diagnostic,
            "bcdedit",
            "bcdedit /v",
            "bcdedit /?",
            "bcdedit /? enum",
            "bcdedit /enum",
            "BCDEDIT.EXE /ENUM ALL /V",
            "bcdedit /enum firmware 2>&1",
            r#"& "C:\Windows\System32\bcdedit.exe" /enum "{current}""#,
            r"bcdedit /store 'C:\Boot files\BCD' /enum bootmgr",
            r#"pwsh -NoProfile -Command "bcdedit /enum '{default}' | Select-Object -First 1""#,
            "cmd.exe /c bcdedit /enum {12345678-9abc-def0-1234-56789abcdef0} /v",
        ] {
            let query = call("exec", json!({"cmd": cmd}));
            assert_eq!(
                PolicyEngine.evaluate(&query, granted.clone()),
                PolicyDecision::Allow,
                "{cmd}"
            );
            assert!(
                matches!(
                    PolicyEngine.evaluate(&query, PolicyContext::default()),
                    PolicyDecision::RequireApproval { family, .. } if family == "exec"
                ),
                "{cmd}"
            );
        }
        let readonly = PolicyContext {
            readonly: true,
            ..granted
        };
        assert!(matches!(
            PolicyEngine.evaluate(&call("exec", json!({"cmd": diagnostic})), readonly),
            PolicyDecision::Reject { .. }
        ));
    }

    #[test]
    fn bcdedit_writes_unknown_forms_and_mixed_commands_still_require_approval() {
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            ..PolicyContext::default()
        };
        for cmd in [
            "bcdedit /deletevalue '{current}' description",
            "bcdedit /import backup",
            "bcdedit /export backup",
            "bcdedit /unknown",
            "bcdedit $args",
            "bcdedit.ps1 /enum",
            r"& $dir\bcdedit.exe /enum",
            r"\\server\share\bcdedit.exe /enum",
            "bcdedit /enum $selector",
            "bcdedit /enum {unknown}",
            "bcdedit /enum all /set description value",
            "bcdedit /enum /v 2>&1 /delete '{default}'",
            "bcdedit /enum all > report.txt",
            "bcdedit /? /set",
            "bcdedit /store $path /enum",
            r"bcdedit /store C:\Boot\BCD /delete '{default}'",
            "bcdedit /enum; bcdedit /timeout 10",
            "bcdedit /enum; if ($ok) { bcdedit /timeout 10 }",
            "bcdedit /enum | ForEach-Object { bcdedit /delete $_ }",
            "bcdedit /enum; $result = bcdedit /set description value",
            "bcdedit /enum 2>&1 | Select-Object -First 1 | bcdedit /set description value",
            r#"cmd /c "bcdedit /enum & bcdedit /delete {default}""#,
            r#"pwsh -Command "bcdedit /enum; & 'C:\Windows\System32\bcdedit.exe' /set description value""#,
        ] {
            assert!(
                matches!(
                    PolicyEngine.evaluate(&call("exec", json!({"cmd": cmd})), granted.clone()),
                    PolicyDecision::RequireApproval { family, description }
                        if family == "exec:destructive" && description.contains(OS_SECURITY_SETTINGS_REASON)
                ),
                "{cmd}"
            );
        }
        assert_eq!(
            irreversible_destructive_command_reason("bcdedit /enum && git push --force"),
            Some(GIT_FORCE_PUSH_REASON)
        );
    }

    #[test]
    fn irreversible_destructive_commands_require_approval_even_with_granted_mutation() {
        let policy = PolicyEngine;
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            workspace_root: Some(PathBuf::from("/workspace")),
            ..PolicyContext::default()
        };

        let cases = [
            (
                r#"adb shell "pm uninstall com.example""#,
                ANDROID_UNINSTALL_REASON,
            ),
            ("adb uninstall com.example", ANDROID_UNINSTALL_REASON),
            (
                r#"adb -s emulator-5554 shell "cmd package uninstall com.example""#,
                ANDROID_UNINSTALL_REASON,
            ),
            ("adb shell pm clear com.example", ANDROID_CLEAR_REASON),
            (
                "adb shell settings put global package_verifier_enable -1",
                DEVICE_SECURITY_SETTINGS_REASON,
            ),
            (
                r#"adb shell "settings put global verifier_verify_adb_installs 0""#,
                DEVICE_SECURITY_SETTINGS_REASON,
            ),
            ("fastboot erase userdata", FASTBOOT_DESTRUCTIVE_REASON),
            ("fastboot flashing unlock", FASTBOOT_DESTRUCTIVE_REASON),
            ("bcdedit /set testsigning on", OS_SECURITY_SETTINGS_REASON),
            (
                r"reg delete HKLM\Software\Example /f",
                OS_SECURITY_SETTINGS_REASON,
            ),
            (
                "Set-MpPreference -DisableRealtimeMonitoring $true",
                OS_SECURITY_SETTINGS_REASON,
            ),
            (
                r#"powershell -NoProfile -Command "Add-MpPreference -ExclusionPath C:\tmp""#,
                OS_SECURITY_SETTINGS_REASON,
            ),
            ("format C:", DISK_ERASE_REASON),
            ("mkfs.ext4 /dev/sdb1", DISK_ERASE_REASON),
            ("dd if=/dev/zero of=/dev/sda bs=1M", DISK_ERASE_REASON),
            (r"cipher /w:C:\", DISK_ERASE_REASON),
            ("git push --force", GIT_FORCE_PUSH_REASON),
            ("git push -f origin main", GIT_FORCE_PUSH_REASON),
            (
                "git push --force-with-lease origin main",
                GIT_FORCE_PUSH_REASON,
            ),
            ("git reset --hard", GIT_HARD_RESET_REASON),
            ("git clean -fdx", GIT_CLEAN_REASON),
            (
                "rm -rf /sdcard/Android/data/com.example",
                OUTSIDE_WORKSPACE_DELETE_REASON,
            ),
            (
                r"Remove-Item -Recurse -Force C:\Users\victim\Documents",
                OUTSIDE_WORKSPACE_DELETE_REASON,
            ),
            (
                r"Remove-Item -Recurse -Force $env:USERPROFILE\Desktop",
                OUTSIDE_WORKSPACE_DELETE_REASON,
            ),
            ("rm -r -f ../outside", OUTSIDE_WORKSPACE_DELETE_REASON),
            (
                "wsl -d Ubuntu -- rm -rf /data/app",
                OUTSIDE_WORKSPACE_DELETE_REASON,
            ),
            (
                r#"bash -c "echo ok && pm uninstall com.example""#,
                ANDROID_UNINSTALL_REASON,
            ),
        ];

        for (cmd, expected_reason) in cases {
            let decision = policy.evaluate(&call("exec", json!({"cmd": cmd})), granted.clone());
            match decision {
                PolicyDecision::RequireApproval {
                    family,
                    description,
                } => {
                    assert_eq!(family, "exec:destructive", "cmd={cmd}");
                    assert!(
                        description.contains(expected_reason),
                        "cmd={cmd}, description={description}"
                    );
                }
                other => panic!(
                    "destructive command {cmd:?} must require approval even with Granted posture, got {other:?}"
                ),
            }
        }

        // Also catches the `command` alias and `py` tool, while readonly still rejects first.
        assert!(matches!(
            policy.evaluate(
                &call("exec", json!({"command": "git reset --hard"})),
                granted.clone()
            ),
            PolicyDecision::RequireApproval { family, .. } if family == "exec:destructive"
        ));
        assert!(matches!(
            policy.evaluate(&call("py", json!({"cmd": "git push --force"})), granted),
            PolicyDecision::RequireApproval { family, .. } if family == "exec:destructive"
        ));
        let readonly = PolicyContext {
            readonly: true,
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            ..PolicyContext::default()
        };
        assert!(matches!(
            policy.evaluate(&call("exec", json!({"cmd": "git reset --hard"})), readonly),
            PolicyDecision::Reject { .. }
        ));
    }

    #[test]
    fn normal_workspace_and_adb_commands_remain_allowed_with_granted_mutation() {
        let policy = PolicyEngine;
        let granted = PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::Granted,
            workspace_root: Some(PathBuf::from("/workspace")),
            ..PolicyContext::default()
        };

        for cmd in [
            "adb devices",
            "adb devices -l",
            "adb pull /sdcard/Download/a.txt ./a.txt",
            "adb push ./app.apk /data/local/tmp/app.apk",
            "adb install -r app.apk",
            "adb shell ls",
            "adb shell dumpsys package com.example",
            "adb shell pidof com.example",
            "adb shell settings get global package_verifier_enable",
            "cargo test",
            "python script.py",
            "git status",
            r#"git commit -m "avoid git reset --hard""#,
            "git push origin main",
            "git reset --soft HEAD~1",
            "git clean -n",
            "rm -rf target",
            "rm -rf work/tmp",
            r"Remove-Item -Recurse -Force work\tmp",
            r#"echo "pm uninstall foo""#,
            r#"Write-Output "adb uninstall com.example""#,
            r#"grep "git reset --hard" README.md"#,
            r#"adb shell "echo 'pm uninstall com.example'""#,
            r"reg query HKLM\Software\Example",
            "fastboot devices",
            "dd if=a.bin of=b.bin",
        ] {
            assert_eq!(
                policy.evaluate(&call("exec", json!({"cmd": cmd})), granted.clone()),
                PolicyDecision::Allow,
                "normal command {cmd:?} must remain allowed under Granted posture"
            );
        }
    }
}

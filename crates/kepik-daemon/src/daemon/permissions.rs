//! Clean 3-mode permission system (`Ask` / `Auto` / `FullAccess`) with
//! persistent global defaults in `settings.json`, per-session overrides,
//! and a deterministic smart session allowlist for "Always allow similar".

use super::*;
use serde::{Deserialize, Serialize};

/// The 3-mode permission posture for a conversation or global default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PermissionMode {
    /// Interactive approval prompt before workspace writes, edits, and commands.
    Ask,
    /// Workspace-confined writes/edits and sandboxed commands run automatically.
    #[default]
    Auto,
    /// Direct host execution and full file access without container friction.
    FullAccess,
}

impl PermissionMode {
    pub(crate) const fn wire_name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::FullAccess => "full_access",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "full_access" | "full-access" | "full" => Some(Self::FullAccess),
            _ => None,
        }
    }

    pub(crate) const fn to_effects_posture(self) -> EffectsPosture {
        match self {
            Self::Ask => EffectsPosture::Staged,
            Self::Auto => EffectsPosture::Project,
            Self::FullAccess => EffectsPosture::Machine,
        }
    }
}

/// Global permission settings persisted in `settings.json`.
///
/// Backward-compatible with existing `settings.json` files that omit these
/// fields or contain unrelated keys such as `KEPIK_MODEL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PersistedPermissionSettings {
    pub(crate) permission_mode: PermissionMode,
    pub(crate) allow_network_in_auto: bool,
    pub(crate) allow_read_outside_project: bool,
}

pub(crate) fn load_permission_settings(home: &Path) -> PersistedPermissionSettings {
    let path = home.join("settings.json");
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<PersistedPermissionSettings>(&bytes).ok())
        .unwrap_or_default()
}

/// Return the persisted global `permission_mode` only when `settings.json`
/// explicitly defines one. Fresh `KEPIK_HOME` directories and legacy
/// `settings.json` files without `permission_mode` return `None` so startup
/// `DaemonConfig` postures (`KEPIK_EFFECTS=staged`, etc.) remain authoritative.
pub(crate) fn load_explicit_permission_mode(home: &Path) -> Option<PermissionMode> {
    let path = home.join("settings.json");
    let bytes = std::fs::read(path).ok()?;
    let root = serde_json::from_slice::<Value>(&bytes).ok()?;
    root.get("permission_mode")
        .and_then(Value::as_str)
        .and_then(PermissionMode::parse)
}

pub(crate) fn save_permission_settings(
    home: &Path,
    settings: PersistedPermissionSettings,
) -> io::Result<PersistedPermissionSettings> {
    std::fs::create_dir_all(home)?;
    let path = home.join("settings.json");
    let mut root = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    root.insert(
        "permission_mode".into(),
        json!(settings.permission_mode.wire_name()),
    );
    root.insert(
        "allow_network_in_auto".into(),
        json!(settings.allow_network_in_auto),
    );
    root.insert(
        "allow_read_outside_project".into(),
        json!(settings.allow_read_outside_project),
    );
    let payload = serde_json::to_vec_pretty(&Value::Object(root))
        .map_err(|error| io::Error::other(format!("serialize settings.json: {error}")))?;
    let tmp = home.join(format!(".settings.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, payload)?;
    if let Err(error) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(settings)
}

/// Deterministic normalized approval scope key for "Always allow similar (session)".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApprovalScopeKey {
    /// Machine-comparable key (e.g. `ssh:10.42.0.10`, `curl:api.github.com`, `cargo:test`, `edit:src/daemon`).
    pub(crate) key: String,
    /// Human-readable pill label (e.g. `ssh → 10.42.0.10`, `cargo test`, `edit → src/daemon`).
    pub(crate) label: String,
}

const DESTRUCTIVE_PROGRAMS: &[&str] = &[
    "rm",
    "rmdir",
    "remove-item",
    "ri",
    "del",
    "erase",
    "rd",
    "format",
    "shutdown",
    "reboot",
    "poweroff",
    "halt",
    "mkfs",
    "dd",
    "fdisk",
    "diskpart",
    "kill",
    "pkill",
    "killall",
    "taskkill",
    "stop-process",
    "sudo",
    "su",
    "runas",
    "doas",
    "chmod",
    "chown",
    "icacls",
    "takeown",
    "reg",
    "regedit",
    "bcdedit",
    "set-mppreference",
    "add-mppreference",
    "cipher",
    "sdelete",
    "shred",
    "wipe",
];

const DESTRUCTIVE_GIT_SUBCOMMANDS: &[&str] = &[
    "push", "reset", "clean", "rebase", "checkout", "restore", "revert",
];

const NETWORK_PROGRAMS: &[&str] = &[
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "curl",
    "wget",
    "invoke-webrequest",
    "iwr",
    "invoke-restmethod",
    "irm",
    "ping",
    "nc",
    "ncat",
    "telnet",
    "ftp",
];

const SUBCOMMAND_PROGRAMS: &[&str] = &[
    "cargo", "git", "npm", "pnpm", "yarn", "go", "dotnet", "docker", "kubectl", "pip", "uv",
    "poetry", "brew", "winget", "apt", "rustup",
];

fn tokenize_command(raw: &str) -> Option<Vec<String>> {
    // Reject shell chaining, pipes, subshells, and redirections that could smuggle destructive commands.
    if raw.contains('\n')
        || raw.contains('\r')
        || raw.contains(';')
        || raw.contains("&&")
        || raw.contains("||")
        || raw.contains('|')
        || raw.contains('`')
        || raw.contains("$(")
        || raw.contains('>')
        || raw.contains('<')
    {
        return None;
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Some(tokens)
}

fn canonical_program(token: &str) -> String {
    let base = token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(token)
        .to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            return stripped.to_owned();
        }
    }
    base
}

fn extract_host_from_url(token: &str) -> Option<String> {
    let (_, rest) = token.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    let clean = host.trim().to_ascii_lowercase();
    (!clean.is_empty() && !clean.contains(char::is_whitespace)).then_some(clean)
}

fn extract_network_host(prog: &str, args: &[String]) -> Option<String> {
    // 1. Prefer an explicit URL argument anywhere in the command (curl, wget, Invoke-WebRequest, etc.).
    for arg in args {
        if arg.contains("://") {
            if let Some(host) = extract_host_from_url(arg) {
                return Some(host);
            }
        }
    }
    // 2. For PowerShell Invoke-WebRequest / Invoke-RestMethod with `-Uri host`.
    for pair in args.windows(2) {
        if pair[0].eq_ignore_ascii_case("-uri") || pair[0].eq_ignore_ascii_case("--url") {
            if let Some(host) = extract_host_from_url(&pair[1]) {
                return Some(host);
            }
            let host = pair[1]
                .split(['/', ':'])
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if !host.is_empty() {
                return Some(host);
            }
        }
    }
    // 3. Positional host for ssh / scp / sftp / rsync / ping / nc / telnet / ftp.
    let value_flags: &[&str] = match prog {
        "ssh" | "scp" | "sftp" => &[
            "-p", "-P", "-i", "-l", "-o", "-F", "-J", "-L", "-R", "-D", "-W", "-b", "-c", "-E",
            "-I", "-m", "-O", "-Q", "-S", "-w",
        ],
        "ping" => &["-c", "-n", "-t", "-W", "-w", "-i", "-I", "-s"],
        "nc" | "ncat" => &["-p", "-s", "-w", "-i", "-x"],
        "curl" | "wget" => &[
            "-X",
            "--request",
            "-H",
            "--header",
            "-d",
            "--data",
            "--data-raw",
            "--data-binary",
            "-o",
            "--output",
            "-u",
            "--user",
            "-A",
            "--user-agent",
            "-m",
            "--max-time",
            "-F",
            "--form",
        ],
        _ => &[],
    };
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if value_flags.contains(&arg.as_str()) {
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        // For scp/rsync, pick the remote spec containing `:` (e.g. `user@10.42.0.10:/tmp/a`).
        if matches!(prog, "scp" | "rsync") && !arg.contains(':') {
            continue;
        }
        let without_path = arg.split(':').next().unwrap_or(arg);
        let without_user = without_path.rsplit('@').next().unwrap_or(without_path);
        let host = without_user
            .trim_matches(|c| c == '[' || c == ']')
            .trim()
            .to_ascii_lowercase();
        if !host.is_empty() && !host.contains('/') {
            return Some(host);
        }
    }
    None
}

fn is_non_allowlistable_family(family: &str) -> bool {
    matches!(family, "exec:destructive" | "mcp:install" | "mcp:config")
}

fn extract_approval_rule_family(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let after_prefix = trimmed.strip_prefix("approval rule ")?;
    for marker in ["for family '", "no family rule for '"] {
        if let Some(marker_idx) = after_prefix.find(marker) {
            let after_marker = &after_prefix[marker_idx + marker.len()..];
            if let Some(close_quote) = after_marker.find('\'') {
                return Some(&after_marker[..close_quote]);
            }
        }
    }
    None
}

fn strip_approval_rule_header(mut raw: &str) -> &str {
    loop {
        let trimmed = raw.trim();
        let Some(after_prefix) = trimmed.strip_prefix("approval rule ") else {
            return trimmed;
        };
        let Some((marker_idx, marker_len)) = ["for family '", "no family rule for '"]
            .into_iter()
            .filter_map(|marker| after_prefix.find(marker).map(|idx| (idx, marker.len())))
            .min_by_key(|&(idx, _)| idx)
        else {
            return trimmed;
        };
        let after_family = &after_prefix[marker_idx + marker_len..];
        let Some(close_quote) = after_family.find('\'') else {
            return trimmed;
        };
        let after_quote = &after_family[close_quote + 1..];
        if let Some(inner) = after_quote
            .strip_prefix("): ")
            .or_else(|| after_quote.strip_prefix(": "))
        {
            raw = inner;
        } else {
            return trimmed;
        }
    }
}

fn is_generic_exec_placeholder(rest: &str) -> bool {
    matches!(
        rest.trim().to_ascii_lowercase().as_str(),
        "" | "execution"
            | "command"
            | "shell"
            | "script"
            | "tool"
            | "action"
            | "approval"
            | "process"
    )
}

fn strip_command_prefix(raw: &str) -> Option<&str> {
    let lower = raw.to_ascii_lowercase();
    for prefix in [
        "exec:", "exec ", "run:", "run ", "command:", "shell:", "py:", "py ",
    ] {
        if lower.starts_with(prefix) {
            return Some(raw[prefix.len()..].trim());
        }
    }
    None
}

fn normalize_parent_dir(path_str: &str) -> String {
    let trimmed = path_str.trim().trim_matches(|c| c == '"' || c == '\'');
    let unescaped = trimmed.replace("\\\\", "\\");
    let normalized = unescaped.replace('\\', "/");
    let parent = match normalized.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((dir, _)) if !dir.is_empty() => {
            let trimmed_dir = dir.trim_end_matches('/');
            if trimmed_dir.is_empty() {
                "/"
            } else {
                trimmed_dir
            }
        }
        _ => ".",
    };
    parent.to_owned()
}

impl ApprovalScopeKey {
    /// Extract a safe, deterministic session allowlist key when the approval family is known.
    /// Destructive execution (`exec:destructive`) and MCP configuration approvals are NEVER
    /// eligible for "Always allow similar" session allowlisting.
    pub(crate) fn from_approval(
        family: &str,
        description: &str,
        preview: Option<&str>,
    ) -> Option<Self> {
        if is_non_allowlistable_family(family) {
            return None;
        }
        if extract_approval_rule_family(description).is_some_and(is_non_allowlistable_family) {
            return None;
        }
        Self::from_stripped_description_and_preview(
            strip_approval_rule_header(description),
            preview,
        )
    }

    /// Extract a safe, deterministic session allowlist key from a gate description and optional preview.
    /// Returns `None` for destructive, chained, or ambiguous commands so they are NEVER auto-allowed.
    pub(crate) fn from_description_and_preview(
        description: &str,
        preview: Option<&str>,
    ) -> Option<Self> {
        let family = extract_approval_rule_family(description).unwrap_or("");
        Self::from_approval(family, description, preview)
    }

    fn from_stripped_description_and_preview(desc: &str, preview: Option<&str>) -> Option<Self> {
        let lower = desc.to_ascii_lowercase();
        if lower.starts_with("irreversible action")
            || lower.starts_with("install mcp server")
            || kepik_core::tools::policy::irreversible_destructive_command_reason(desc).is_some()
        {
            return None;
        }
        if preview.is_some_and(|prev| {
            kepik_core::tools::policy::irreversible_destructive_command_reason(prev).is_some()
        }) {
            return None;
        }

        // 1. File effects: `write <path>` or `edit <path>` (or `write: <path>`).
        for tool in ["write", "edit"] {
            if let Some(rest) = lower
                .strip_prefix(&format!("{tool} "))
                .or_else(|| lower.strip_prefix(&format!("{tool}:")))
            {
                let original_rest = &desc[desc.len() - rest.len()..];
                let path = original_rest.split_whitespace().next()?;
                if path.is_empty() || path.starts_with('[') {
                    return None;
                }
                let parent = normalize_parent_dir(path);
                return Some(Self {
                    key: format!("{tool}:{parent}"),
                    label: format!("{tool} → {parent}"),
                });
            }
        }

        // 2. Shell / command execution: parse explicit command prefixes when
        //    they carry a concrete command; otherwise prefer preview so generic
        //    or opaque descriptions never collapse onto `"approval"` or
        //    `"execution"`.
        if let Some(rest) = strip_command_prefix(desc) {
            if !is_generic_exec_placeholder(rest) {
                return Self::from_command(rest);
            }
        }

        // The entire preview must identify one command. A first line or a
        // redacted value cannot describe the scope of a future approval.
        let preview_line = preview?.trim();
        if preview_line.is_empty()
            || preview_line.contains(['\n', '\r'])
            || preview_line.contains("[redacted")
        {
            return None;
        }
        let preview_cmd = strip_command_prefix(preview_line).unwrap_or(preview_line);
        Self::from_command(preview_cmd)
    }

    pub(crate) fn from_command(command: &str) -> Option<Self> {
        if kepik_core::tools::policy::irreversible_destructive_command_reason(command).is_some() {
            return None;
        }
        let tokens = tokenize_command(command.trim())?;
        let first = tokens.first()?;
        let prog = canonical_program(first);
        if prog.is_empty()
            || DESTRUCTIVE_PROGRAMS.contains(&prog.as_str())
            || matches!(prog.as_str(), "approval" | "execution" | "unknown")
        {
            return None;
        }
        let args = &tokens[1..];

        // Network / remote-host commands: normalize to `(program, target_host)`.
        if NETWORK_PROGRAMS.contains(&prog.as_str()) {
            let host = extract_network_host(&prog, args)?;
            let display_prog = match prog.as_str() {
                "invoke-webrequest" | "iwr" | "invoke-restmethod" | "irm" => "http",
                other => other,
            };
            return Some(Self {
                key: format!("{display_prog}:{host}"),
                label: format!("{display_prog} → {host}"),
            });
        }

        // Regular shell commands: normalize to `(program, subcommand)` with destructive checks.
        if SUBCOMMAND_PROGRAMS.contains(&prog.as_str()) {
            let subcmd = args
                .iter()
                .find(|arg| !arg.starts_with('-'))
                .map(|s| s.to_ascii_lowercase())?;
            if prog == "git" {
                if DESTRUCTIVE_GIT_SUBCOMMANDS.contains(&subcmd.as_str()) {
                    return None;
                }
                if (subcmd == "branch" || subcmd == "tag")
                    && args
                        .iter()
                        .any(|a| a == "-D" || a == "-d" || a == "--delete")
                {
                    return None;
                }
                if subcmd == "stash" && args.iter().any(|a| a == "drop" || a == "clear") {
                    return None;
                }
            }
            if matches!(prog.as_str(), "docker" | "kubectl")
                && matches!(
                    subcmd.as_str(),
                    "rm" | "rmi" | "prune" | "delete" | "destroy" | "system" | "kill"
                )
            {
                return None;
            }
            return Some(Self {
                key: format!("{prog}:{subcmd}"),
                label: format!("{prog} {subcmd}"),
            });
        }

        // Other safe single-purpose tools (e.g. pytest, make, ctest, ninja, ls, cat).
        Some(Self {
            key: prog.clone(),
            label: prog,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EffectiveTurnPermissions {
    pub(super) posture: EffectsPosture,
    pub(super) workspace_access: WorkspaceAccess,
    pub(super) network: kepik_core::NetworkMode,
    pub(super) mode: Option<PermissionMode>,
}

impl Daemon {
    pub(super) fn session_permission_override(meta: &Map<String, Value>) -> Option<PermissionMode> {
        meta.get("permission_mode")
            .and_then(Value::as_str)
            .filter(|raw| *raw != "default")
            .and_then(PermissionMode::parse)
    }

    /// Resolve the effective posture, workspace access, and network ceiling for
    /// a turn from `DaemonConfig`, live global `settings.json` (`permission_mode`
    /// and `allow_network_in_auto`), and any per-session override.
    pub(super) fn resolve_turn_permissions(
        &self,
        meta: &Map<String, Value>,
    ) -> EffectiveTurnPermissions {
        if self.config.folderless
            || self.config.read_only_slice
            || self.config.effects == EffectsPosture::Off
        {
            return EffectiveTurnPermissions {
                posture: EffectsPosture::Off,
                workspace_access: self.config.workspace_access(),
                network: self.config.sandbox_exec_net(),
                mode: None,
            };
        }
        let session_override = Self::session_permission_override(meta);
        let global_explicit = self.settings.explicit_permission_mode();
        // Administrator authority is temporary and lives only on the private
        // single-session connection. Never write it to the user's settings.
        let effective_mode = if self.admin_session.is_some() {
            Some(PermissionMode::FullAccess)
        } else {
            session_override.or(global_explicit)
        };
        let posture = match effective_mode {
            Some(mode) => mode.to_effects_posture(),
            None => self.config.effects,
        };
        let workspace_access = match effective_mode {
            Some(PermissionMode::FullAccess) => {
                if cfg!(windows) {
                    WorkspaceAccess::MachineCommands
                } else {
                    WorkspaceAccess::MachineFiles
                }
            }
            Some(PermissionMode::Auto | PermissionMode::Ask) => WorkspaceAccess::Project,
            None => self.config.workspace_access(),
        };
        let network = match effective_mode {
            Some(PermissionMode::FullAccess) => kepik_core::NetworkMode::Full,
            Some(PermissionMode::Auto) => {
                if self.settings.permission_settings().allow_network_in_auto {
                    kepik_core::NetworkMode::Full
                } else {
                    kepik_core::NetworkMode::Isolated
                }
            }
            Some(PermissionMode::Ask) => kepik_core::NetworkMode::Isolated,
            None => self.config.sandbox_exec_net(),
        };
        EffectiveTurnPermissions {
            posture,
            workspace_access,
            network,
            mode: effective_mode,
        }
    }

    pub(crate) fn is_session_scope_allowed(&self, session_id: &str, scope_key: &str) -> bool {
        self.session_allowlist
            .lock()
            .expect("session allowlist lock poisoned")
            .get(session_id)
            .is_some_and(|set| set.contains(scope_key))
    }

    pub(crate) fn remember_session_scope(&self, session_id: &str, scope_key: String) {
        self.session_allowlist
            .lock()
            .expect("session allowlist lock poisoned")
            .entry(session_id.to_owned())
            .or_default()
            .insert(scope_key);
    }

    pub(super) fn session_allowlist_entries(&self, session_id: &str) -> Vec<String> {
        self.session_allowlist
            .lock()
            .expect("session allowlist lock poisoned")
            .get(session_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub(super) fn global_permissions_state(&self) -> Value {
        let global = self.settings.permission_settings();
        json!({
            "scope": "global",
            "mode": global.permission_mode.wire_name(),
            "default_mode": global.permission_mode.wire_name(),
            "posture": global.permission_mode.to_effects_posture().as_str(),
            "allow_network_in_auto": global.allow_network_in_auto,
            "allow_read_outside_project": global.allow_read_outside_project,
        })
    }

    pub(crate) fn permissions_state(&self, sid: &str, meta: &Map<String, Value>) -> Value {
        let global = self.settings.permission_settings();
        let session_override = Self::session_permission_override(meta);
        let admin = self.admin_session.as_deref() == Some(sid);
        let effective = if admin {
            PermissionMode::FullAccess
        } else {
            session_override.unwrap_or(global.permission_mode)
        };
        let override_wire = session_override.map_or("default", PermissionMode::wire_name);
        let allowlist = self.session_allowlist_entries(sid);
        json!({
            "session_id": sid,
            "administrator": admin,
            "mode": effective.wire_name(),
            "override": override_wire,
            "default_mode": global.permission_mode.wire_name(),
            "posture": effective.to_effects_posture().as_str(),
            "allow_network_in_auto": global.allow_network_in_auto,
            "allow_read_outside_project": global.allow_read_outside_project,
            "allowlist": allowlist,
        })
    }

    pub(super) async fn permissions_request(&self, params: &Value) -> io::Result<Value> {
        if params.get("scope").and_then(Value::as_str) == Some("global") {
            let mut current = self.settings.permission_settings();
            let mut changed = false;
            if let Some(raw_mode) = params.get("mode") {
                let parsed = raw_mode
                    .as_str()
                    .and_then(PermissionMode::parse)
                    .ok_or_else(|| invalid("Invalid permission mode."))?;
                current.permission_mode = parsed;
                changed = true;
            }
            if let Some(net) = params.get("allow_network_in_auto") {
                current.allow_network_in_auto = net
                    .as_bool()
                    .ok_or_else(|| invalid("allow_network_in_auto must be a boolean."))?;
                changed = true;
            }
            if let Some(read_out) = params.get("allow_read_outside_project") {
                current.allow_read_outside_project = read_out
                    .as_bool()
                    .ok_or_else(|| invalid("allow_read_outside_project must be a boolean."))?;
                changed = true;
            }
            if changed {
                self.settings.set_permission_settings(current)?;
            }
            return Ok(self.global_permissions_state());
        }

        let sid = session_id_from(params, "permissions")?;
        let journal = self.open_client_journal(sid)?;
        let Some(mode_val) = params.get("mode") else {
            return Ok(self.permissions_state(sid, &journal.meta()));
        };
        let mode_str = mode_val
            .as_str()
            .ok_or_else(|| invalid("Invalid permission mode."))?;
        let canonical = if mode_str == "default" {
            "default"
        } else {
            PermissionMode::parse(mode_str)
                .ok_or_else(|| invalid("Invalid permission mode."))?
                .wire_name()
        };
        for _ in 0..2 {
            let actor = self.ensure_session_actor(sid)?;
            let (response, rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::SetPermissionMode {
                    mode: canonical.into(),
                    response,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(sid, actor.generation);
                continue;
            }
            return rx.await.map_err(|_| invalid("Session actor stopped."))?;
        }
        Err(invalid("Session actor unavailable."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_settings_round_trip_and_backward_compat_with_existing_json() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_permission_settings(dir.path()),
            PersistedPermissionSettings {
                permission_mode: PermissionMode::Auto,
                allow_network_in_auto: false,
                allow_read_outside_project: false,
            }
        );

        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"KEPIK_MODEL":"gpt-5.4","custom_flag":true}"#,
        )
        .unwrap();
        assert_eq!(
            load_permission_settings(dir.path()).permission_mode,
            PermissionMode::Auto
        );

        let saved = save_permission_settings(
            dir.path(),
            PersistedPermissionSettings {
                permission_mode: PermissionMode::FullAccess,
                allow_network_in_auto: true,
                allow_read_outside_project: true,
            },
        )
        .unwrap();
        assert_eq!(saved.permission_mode, PermissionMode::FullAccess);
        assert_eq!(load_permission_settings(dir.path()), saved);

        let raw: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(raw["KEPIK_MODEL"], "gpt-5.4");
        assert_eq!(raw["custom_flag"], true);
        assert_eq!(raw["permission_mode"], "full_access");
        assert_eq!(raw["allow_network_in_auto"], true);
        assert_eq!(raw["allow_read_outside_project"], true);
    }

    #[test]
    fn permission_mode_maps_to_expected_effects_postures() {
        assert_eq!(
            PermissionMode::Ask.to_effects_posture(),
            EffectsPosture::Staged
        );
        assert_eq!(
            PermissionMode::Auto.to_effects_posture(),
            EffectsPosture::Project
        );
        assert_eq!(
            PermissionMode::FullAccess.to_effects_posture(),
            EffectsPosture::Machine
        );
    }

    #[test]
    fn smart_allowlist_normalizes_network_hosts_commands_and_files() {
        // Same host matches across different ssh commands; different host does NOT match.
        let ssh1 = ApprovalScopeKey::from_command("ssh -p 2222 admin@10.42.0.10 uptime").unwrap();
        let ssh2 = ApprovalScopeKey::from_command("ssh root@10.42.0.10 df -h").unwrap();
        let ssh_other = ApprovalScopeKey::from_command("ssh admin@10.42.0.99 uptime").unwrap();
        assert_eq!(ssh1.key, "ssh:10.42.0.10");
        assert_eq!(ssh1.label, "ssh → 10.42.0.10");
        assert_eq!(ssh1, ssh2);
        assert_ne!(ssh1.key, ssh_other.key);

        // curl & Invoke-RestMethod normalize to host.
        let curl1 =
            ApprovalScopeKey::from_command("curl -s https://api.github.com/repos/a/b").unwrap();
        let curl2 = ApprovalScopeKey::from_command(
            "curl -H 'Accept: application/json' https://api.github.com/user",
        )
        .unwrap();
        let curl_other = ApprovalScopeKey::from_command("curl https://example.com/data").unwrap();
        assert_eq!(curl1.key, "curl:api.github.com");
        assert_eq!(curl1.label, "curl → api.github.com");
        assert_eq!(curl1, curl2);
        assert_ne!(curl1.key, curl_other.key);

        let ps = ApprovalScopeKey::from_command(
            "Invoke-RestMethod -Uri https://10.42.0.10:8443/api/v1/status",
        )
        .unwrap();
        assert_eq!(ps.key, "http:10.42.0.10");
        assert_eq!(ps.label, "http → 10.42.0.10");

        // Regular shell commands normalize to (program, subcommand).
        let cargo = ApprovalScopeKey::from_command("cargo test -p kepik-daemon --lib").unwrap();
        assert_eq!(cargo.key, "cargo:test");
        assert_eq!(cargo.label, "cargo test");

        let git = ApprovalScopeKey::from_command("git status --short").unwrap();
        assert_eq!(git.key, "git:status");
        assert_eq!(git.label, "git status");

        // File effects normalize to (tool, parent_dir).
        let edit = ApprovalScopeKey::from_description_and_preview(
            "edit crates/kepik-daemon/src/daemon.rs",
            None,
        )
        .unwrap();
        assert_eq!(edit.key, "edit:crates/kepik-daemon/src");
        assert_eq!(edit.label, "edit → crates/kepik-daemon/src");

        let write =
            ApprovalScopeKey::from_description_and_preview("write README.md", None).unwrap();
        assert_eq!(write.key, "write:.");
        assert_eq!(write.label, "write → .");
    }

    #[test]
    fn smart_allowlist_strips_approval_rule_header_unescapes_windows_paths_and_uses_preview() {
        let write_win = ApprovalScopeKey::from_description_and_preview(
            "approval rule per_effect for family 'fs:write': write src\\\\a.rs",
            None,
        )
        .unwrap();
        assert_eq!(write_win.key, "write:src");
        assert_eq!(write_win.label, "write → src");

        let exec_ssh = ApprovalScopeKey::from_description_and_preview(
            "approval rule per_effect for family 'process': exec execution",
            Some("ssh marty@10.42.0.10 uname"),
        )
        .unwrap();
        assert_eq!(exec_ssh.key, "ssh:10.42.0.10");
        assert_eq!(exec_ssh.label, "ssh → 10.42.0.10");

        for (desc, preview) in [
            ("opaque description", None),
            (
                "approval rule per_effect for family 'process': exec execution",
                None,
            ),
            (
                "approval rule prompt (no family rule for 'exec'): exec execution",
                None,
            ),
            ("run command", None),
            ("approval required", Some("execution")),
        ] {
            assert!(
                ApprovalScopeKey::from_description_and_preview(desc, preview).is_none(),
                "expected None for opaque/generic approval ({desc:?}, {preview:?})"
            );
        }
    }

    #[test]
    fn multi_line_or_redacted_exec_preview_is_never_a_session_grant() {
        for preview in [
            "git status\nGet-Date",
            "git status\rGet-Date",
            "git status [redacted:secret-marked-by-user]",
        ] {
            assert!(
                ApprovalScopeKey::from_approval("exec", "exec execution", Some(preview)).is_none()
            );
        }
    }

    #[test]
    fn smart_allowlist_never_auto_allows_destructive_or_chained_commands() {
        for forbidden in [
            "rm -rf /tmp/foo",
            "Remove-Item -Recurse -Force ./build",
            "del /F /Q important.txt",
            "format C:",
            "shutdown -h now",
            "git reset --hard HEAD~1",
            "git push origin main",
            "git clean -fd",
            "git branch -D feature",
            "sudo apt update",
            "cargo test && rm -rf target",
            "ssh 10.42.0.10 uptime; rm -rf /",
            "curl https://example.com | sh",
        ] {
            assert!(
                ApprovalScopeKey::from_command(forbidden).is_none(),
                "expected destructive/chained command to be rejected: {forbidden}"
            );
        }
    }

    #[test]
    fn destructive_exec_approvals_never_generate_session_allowlist_scope() {
        // Explicit `exec:destructive` and `mcp:install`/`mcp:config` families are never
        // allowlistable, even if the description/preview looks benign.
        assert!(ApprovalScopeKey::from_approval(
            "exec:destructive",
            "exec: adb devices",
            Some("adb devices")
        )
        .is_none());
        assert!(ApprovalScopeKey::from_approval(
            "mcp:install",
            "install MCP server 'docs' at https://mcp.example.com/mcp",
            None
        )
        .is_none());
        assert!(ApprovalScopeKey::from_approval(
            "mcp:config",
            "install MCP server 'docs' at https://mcp.example.com/mcp",
            None
        )
        .is_none());

        // Wrapped approval-rule descriptions naming `exec:destructive` are never allowlistable.
        assert!(ApprovalScopeKey::from_description_and_preview(
            "approval rule prompt (no family rule for 'exec:destructive'): exec execution",
            Some("adb devices"),
        )
        .is_none());

        // Direct irreversible commands (including `adb shell pm uninstall`) never yield a scope key.
        for destructive_cmd in [
            "adb shell pm uninstall com.example",
            r#"adb shell "pm uninstall com.example""#,
            "adb uninstall com.example",
            "adb shell pm clear com.example",
            "adb shell settings put global package_verifier_enable -1",
            "fastboot erase userdata",
            "Set-MpPreference -DisableRealtimeMonitoring $true",
        ] {
            assert!(
                ApprovalScopeKey::from_command(destructive_cmd).is_none(),
                "destructive command must never produce a session allowlist key: {destructive_cmd}"
            );
            assert!(
                ApprovalScopeKey::from_description_and_preview(
                    "exec execution",
                    Some(destructive_cmd)
                )
                .is_none(),
                "destructive preview must never produce a session allowlist key: {destructive_cmd}"
            );
        }

        // End-to-end check across Ask (`PerEffect`), Auto (`Granted`), and FullAccess (`Granted`
        // + network): `exec:destructive` still demands approval and produces `None` scope key.
        let call = kepik_core::ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: "c-destructive".into(),
            session_id: "s-destructive".into(),
            tool: "exec".into(),
            arguments: json!({"cmd": "adb shell pm uninstall com.example"}),
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: Map::new(),
        };
        let contexts = [
            kepik_core::tools::PolicyContext {
                workspace_write: true,
                mutation_approval: kepik_core::tools::MutationApproval::PerEffect,
                ..kepik_core::tools::PolicyContext::default()
            },
            kepik_core::tools::PolicyContext {
                workspace_write: true,
                mutation_approval: kepik_core::tools::MutationApproval::Granted,
                ..kepik_core::tools::PolicyContext::default()
            },
            kepik_core::tools::PolicyContext {
                workspace_write: true,
                mutation_approval: kepik_core::tools::MutationApproval::Granted,
                network: true,
                network_hosts: vec!["*".into()],
                ..kepik_core::tools::PolicyContext::default()
            },
        ];
        for context in contexts {
            match kepik_core::tools::PolicyEngine.evaluate(&call, context) {
                kepik_core::tools::PolicyDecision::RequireApproval {
                    family,
                    description,
                } => {
                    assert_eq!(family, "exec:destructive");
                    assert!(ApprovalScopeKey::from_approval(
                        &family,
                        &description,
                        Some("adb shell pm uninstall com.example")
                    )
                    .is_none());
                    assert!(ApprovalScopeKey::from_description_and_preview(
                        &description,
                        Some("adb shell pm uninstall com.example")
                    )
                    .is_none());
                }
                other => panic!("expected exec:destructive approval, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn per_session_permission_mode_is_durable_isolated_and_validated() {
        let state = tempfile::tempdir().unwrap();
        let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let work = tempfile::tempdir().unwrap();
        for sid in ["chat-a", "chat-b"] {
            let reply = daemon
                .handle_request(RpcRequest::new(
                    "new",
                    "new",
                    json!({"session_id": sid, "model": "gpt-6.2-sol", "cwd": work.path()}),
                ))
                .await;
            assert!(reply.error.is_none());
        }

        let initial = daemon
            .permissions_request(&json!({"session_id": "chat-a"}))
            .await
            .unwrap();
        assert_eq!(initial["mode"], "auto");
        assert_eq!(initial["override"], "default");
        assert_eq!(initial["posture"], "project");

        let req = RpcRequest::new(
            "set-perms",
            "set_session_permissions",
            json!({"session_id": "chat-a", "mode": "full_access"}),
        );
        assert_eq!(
            daemon.mutation_target_session(&req),
            Some(Ok("chat-a".to_owned()))
        );
        let updated = daemon.handle_request(req).await.result.unwrap();
        assert_eq!(updated["mode"], "full_access");
        assert_eq!(updated["override"], "full_access");
        assert_eq!(updated["posture"], "machine");

        let updated_b = daemon
            .permissions_request(&json!({"session_id": "chat-b", "mode": "ask"}))
            .await
            .unwrap();
        assert_eq!(updated_b["mode"], "ask");
        assert_eq!(updated_b["override"], "ask");
        assert_eq!(updated_b["posture"], "staged");

        for bad in [json!("yolo"), json!(123), Value::Null] {
            assert!(daemon
                .permissions_request(&json!({"session_id": "chat-a", "mode": bad}))
                .await
                .is_err());
        }

        let restarted = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let attached_a = restarted.attach(&json!({"session_id": "chat-a"})).unwrap();
        assert_eq!(attached_a["permissions"]["mode"], "full_access");
        assert_eq!(attached_a["permissions"]["override"], "full_access");
        let attached_b = restarted.attach(&json!({"session_id": "chat-b"})).unwrap();
        assert_eq!(attached_b["permissions"]["mode"], "ask");
        assert_eq!(attached_b["permissions"]["override"], "ask");

        let global = restarted
            .permissions_request(&json!({
                "scope": "global",
                "mode": "ask",
                "allow_network_in_auto": true
            }))
            .await
            .unwrap();
        assert_eq!(global["mode"], "ask");
        assert_eq!(global["allow_network_in_auto"], true);

        let reset_a = restarted
            .permissions_request(&json!({"session_id": "chat-a", "mode": "default"}))
            .await
            .unwrap();
        assert_eq!(reset_a["override"], "default");
        assert_eq!(reset_a["mode"], "ask");
        assert_eq!(reset_a["default_mode"], "ask");
        assert_eq!(reset_a["allow_network_in_auto"], true);
    }

    #[tokio::test]
    async fn live_global_permission_mode_updates_turn_permissions_without_restart() {
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_project_effects(work.path()).unwrap();
        let daemon = Daemon::new(config).unwrap();

        let reply = daemon
            .handle_request(RpcRequest::new(
                "new-default",
                "new",
                json!({"session_id": "chat-default", "model": "gpt-6.2-sol", "cwd": work.path()}),
            ))
            .await;
        assert!(reply.error.is_none());
        let reply = daemon
            .handle_request(RpcRequest::new(
                "new-pinned",
                "new",
                json!({"session_id": "chat-pinned", "model": "gpt-6.2-sol", "cwd": work.path()}),
            ))
            .await;
        assert!(reply.error.is_none());
        daemon
            .permissions_request(&json!({"session_id": "chat-pinned", "mode": "ask"}))
            .await
            .unwrap();

        // Update global permission_mode live to FullAccess (no daemon restart).
        daemon
            .permissions_request(&json!({"scope": "global", "mode": "full_access"}))
            .await
            .unwrap();
        let default_meta = daemon.open_client_journal("chat-default").unwrap().meta();
        let resolved = daemon.resolve_turn_permissions(&default_meta);
        assert_eq!(resolved.posture, EffectsPosture::Machine);
        assert_eq!(
            resolved.workspace_access,
            if cfg!(windows) {
                WorkspaceAccess::MachineCommands
            } else {
                WorkspaceAccess::MachineFiles
            }
        );
        assert_eq!(resolved.network, kepik_core::NetworkMode::Full);
        assert_eq!(resolved.mode, Some(PermissionMode::FullAccess));

        // Update global permission_mode live to Ask (falls back to Staged + Isolated).
        daemon
            .permissions_request(&json!({"scope": "global", "mode": "ask"}))
            .await
            .unwrap();
        let resolved = daemon.resolve_turn_permissions(&default_meta);
        assert_eq!(resolved.posture, EffectsPosture::Staged);
        assert_eq!(resolved.workspace_access, WorkspaceAccess::Project);
        assert_eq!(resolved.network, kepik_core::NetworkMode::Isolated);
        assert_eq!(resolved.mode, Some(PermissionMode::Ask));

        // Update global permission_mode live to Auto with allow_network_in_auto=true.
        daemon
            .permissions_request(&json!({
                "scope": "global",
                "mode": "auto",
                "allow_network_in_auto": true
            }))
            .await
            .unwrap();
        let resolved = daemon.resolve_turn_permissions(&default_meta);
        assert_eq!(resolved.posture, EffectsPosture::Project);
        assert_eq!(resolved.workspace_access, WorkspaceAccess::Project);
        assert_eq!(resolved.network, kepik_core::NetworkMode::Full);
        assert_eq!(resolved.mode, Some(PermissionMode::Auto));

        // Per-session override remains authoritative over global changes.
        let pinned_meta = daemon.open_client_journal("chat-pinned").unwrap().meta();
        let pinned = daemon.resolve_turn_permissions(&pinned_meta);
        assert_eq!(pinned.posture, EffectsPosture::Staged);
        assert_eq!(pinned.workspace_access, WorkspaceAccess::Project);
        assert_eq!(pinned.network, kepik_core::NetworkMode::Isolated);
        assert_eq!(pinned.mode, Some(PermissionMode::Ask));
    }

    #[tokio::test]
    async fn full_access_daemon_downgrade_to_auto_or_ask_never_leaks_full_network() {
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_machine_effects(work.path()).unwrap();
        config.set_sandbox_exec_net(kepik_core::NetworkMode::Full);
        config.sandbox_exec_root_machine = cfg!(windows);
        let daemon = Daemon::new(config).unwrap();

        for sid in ["chat-auto", "chat-ask"] {
            let reply = daemon
                .handle_request(RpcRequest::new(
                    sid,
                    "new",
                    json!({"session_id": sid, "model": "gpt-6.2-sol", "cwd": work.path()}),
                ))
                .await;
            assert!(reply.error.is_none());
        }
        daemon
            .permissions_request(&json!({"session_id": "chat-auto", "mode": "auto"}))
            .await
            .unwrap();
        daemon
            .permissions_request(&json!({"session_id": "chat-ask", "mode": "ask"}))
            .await
            .unwrap();

        let auto_meta = daemon.open_client_journal("chat-auto").unwrap().meta();
        let auto_perms = daemon.resolve_turn_permissions(&auto_meta);
        assert_eq!(auto_perms.posture, EffectsPosture::Project);
        assert_eq!(auto_perms.workspace_access, WorkspaceAccess::Project);
        assert_eq!(auto_perms.network, kepik_core::NetworkMode::Isolated);

        let ask_meta = daemon.open_client_journal("chat-ask").unwrap().meta();
        let ask_perms = daemon.resolve_turn_permissions(&ask_meta);
        assert_eq!(ask_perms.posture, EffectsPosture::Staged);
        assert_eq!(ask_perms.workspace_access, WorkspaceAccess::Project);
        assert_eq!(ask_perms.network, kepik_core::NetworkMode::Isolated);
    }

    #[test]
    fn staged_daemon_without_saved_permission_mode_preserves_staged_posture_and_off_never_escalates(
    ) {
        let state = tempfile::tempdir().unwrap();
        std::fs::write(
            state.path().join("settings.json"),
            r#"{"KEPIK_MODEL":"gpt-5.4"}"#,
        )
        .unwrap();
        assert_eq!(load_explicit_permission_mode(state.path()), None);

        let mut staged_cfg = DaemonConfig::loopback(state.path());
        staged_cfg.effects = EffectsPosture::Staged;
        let staged_daemon = Daemon::new(staged_cfg).unwrap();
        let empty_meta = Map::new();
        let staged_perms = staged_daemon.resolve_turn_permissions(&empty_meta);
        assert_eq!(staged_perms.posture, EffectsPosture::Staged);
        assert_eq!(staged_perms.workspace_access, WorkspaceAccess::Project);
        assert_eq!(staged_perms.network, kepik_core::NetworkMode::Isolated);
        assert_eq!(staged_perms.mode, None);

        // Read-only / effects-off daemon must never escalate even if settings.json
        // and session metadata request FullAccess.
        save_permission_settings(
            state.path(),
            PersistedPermissionSettings {
                permission_mode: PermissionMode::FullAccess,
                allow_network_in_auto: true,
                allow_read_outside_project: true,
            },
        )
        .unwrap();
        let mut off_cfg = DaemonConfig::loopback(state.path());
        off_cfg.effects = EffectsPosture::Off;
        let off_daemon = Daemon::new(off_cfg).unwrap();
        let mut full_meta = Map::new();
        full_meta.insert("permission_mode".into(), json!("full_access"));
        let off_perms = off_daemon.resolve_turn_permissions(&full_meta);
        assert_eq!(off_perms.posture, EffectsPosture::Off);
        assert_eq!(off_perms.workspace_access, WorkspaceAccess::Project);
        assert_eq!(off_perms.network, kepik_core::NetworkMode::Isolated);
        assert_eq!(off_perms.mode, None);
    }
}

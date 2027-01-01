//! Engine-owned cumulative `ChangeSet` folded deterministically from workspace
//! mutation receipts (`write` / `edit` actions and terminal receipts).
//!
//! Pure over journal events and structured mutation receipts: no filesystem I/O,
//! no environment reads, and no clock. Uncertain or unverified mutations fail
//! closed into `uncertain_paths` so an in-doubt mutation can never produce a
//! clean verified `ChangeSet`.

use crate::journal::JournalEvent;
use crate::quality::verdict::{sha256_hex, EMPTY_CHANGE_SET_HASH};
use crate::tools::receipt::is_workspace_mutation;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What kind of workspace mutation was observed for a path.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationKind {
    Create,
    Modify,
    Delete,
}

impl MutationKind {
    /// Stable lowercase spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Modify => "modify",
            Self::Delete => "delete",
        }
    }

    /// Parse the stable lowercase spelling.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "create" => Some(Self::Create),
            "modify" => Some(Self::Modify),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

/// Terminal disposition of one workspace mutation receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationReceiptOutcome {
    Applied,
    NoEffect,
    Uncertain,
}

/// One structured workspace mutation receipt (parsed from journal rows or
/// constructed directly in tests).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MutationReceipt {
    pub call_id: String,
    pub tool: String,
    pub path: Option<String>,
    pub kind: Option<MutationKind>,
    pub content_sha256: Option<String>,
    pub outcome: MutationReceiptOutcome,
}

impl MutationReceipt {
    /// Construct a verified applied mutation receipt.
    pub fn applied(
        call_id: impl Into<String>,
        tool: impl Into<String>,
        path: impl Into<String>,
        kind: MutationKind,
        content_sha256: impl Into<String>,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool: tool.into(),
            path: Some(path.into()),
            kind: Some(kind),
            content_sha256: Some(content_sha256.into()),
            outcome: MutationReceiptOutcome::Applied,
        }
    }

    /// Construct an explicit non-effect receipt (refused, denied, or failed
    /// before publication).
    pub fn no_effect(
        call_id: impl Into<String>,
        tool: impl Into<String>,
        path: Option<String>,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool: tool.into(),
            path,
            kind: None,
            content_sha256: None,
            outcome: MutationReceiptOutcome::NoEffect,
        }
    }

    /// Construct an uncertain / in-doubt mutation receipt.
    pub fn uncertain(
        call_id: impl Into<String>,
        tool: impl Into<String>,
        path: Option<String>,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool: tool.into(),
            path,
            kind: None,
            content_sha256: None,
            outcome: MutationReceiptOutcome::Uncertain,
        }
    }
}

/// Configurable, deterministic rule set for protected oracle, test, workflow,
/// and quality-gate paths.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProtectedPathPolicy {
    pub extra_prefixes: Vec<String>,
    pub extra_exact_paths: Vec<String>,
}

impl ProtectedPathPolicy {
    /// Whether `path` matches a protected test, oracle, CI workflow, or
    /// quality-register surface.
    pub fn is_protected(&self, path: &str) -> bool {
        let Some(canon) = canonical_key(path) else {
            return false;
        };
        if is_default_protected_canonical(&canon) {
            return true;
        }
        for prefix in &self.extra_prefixes {
            if let Some(canon_prefix) = canonicalize_relative_path(prefix) {
                if canon == canon_prefix || canon.starts_with(&format!("{canon_prefix}/")) {
                    return true;
                }
            }
        }
        self.extra_exact_paths.iter().any(|exact| {
            canonicalize_relative_path(exact).is_some_and(|canon_exact| canon == canon_exact)
        })
    }
}

/// Deterministic default protected oracle/test/gate path predicate.
pub fn is_protected_oracle_path(path: &str) -> bool {
    ProtectedPathPolicy::default().is_protected(path)
}

fn is_default_protected_canonical(canon: &str) -> bool {
    // An absolute key can name a file of the project. Look for the protected
    // places below any directory, so that spelling never hides one.
    let absolute = is_absolute_key(canon);
    let below = |place: &str| {
        canon == place
            || canon.starts_with(&format!("{place}/"))
            || (absolute && format!("{canon}/").contains(&format!("/{place}/")))
    };
    if below(".github/workflows")
        || below("docs/research/slop/mechanism-register.json")
        || below("docs/research/slop/symptom-matrix.json")
    {
        return true;
    }
    let mut segments = canon.split('/');
    let file_name = canon.rsplit('/').next().unwrap_or(canon);
    if segments.any(|segment| segment == "tests") {
        return true;
    }
    if file_name.ends_with("_test.rs")
        || (file_name.starts_with("tests_") && file_name.ends_with(".rs"))
        || matches!(file_name, "CLAUDE.md" | "Cargo.lock")
    {
        return true;
    }
    false
}

/// Lexically canonicalize a workspace-relative path using `/` separators.
///
/// Rejects empty paths, NUL bytes, absolute/drive paths, and `..` traversal
/// past the workspace root.
pub fn canonicalize_relative_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }

    let mut segments: Vec<&str> = Vec::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join("/"))
}

/// Identify a changed file. With machine file access a receipt can name a
/// local absolute path (`C:/notes/a.md`, `/srv/a.md`), which is as certain as
/// a relative one. Network shares and drive-relative paths stay unidentified.
fn canonical_key(raw: &str) -> Option<String> {
    let path = raw.replace('\\', "/");
    let root = match path.as_bytes() {
        [b'/', b'/', ..] => return None,
        [b'/', ..] => 1,
        [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => 3,
        _ => return canonicalize_relative_path(raw),
    };
    let rest = canonicalize_relative_path(&path[root..])?;
    Some(path[..root].to_ascii_uppercase() + &rest)
}

fn is_absolute_key(key: &str) -> bool {
    key.starts_with('/') || key.as_bytes().get(1) == Some(&b':')
}

/// Per-path cumulative mutation entry inside a [`ChangeSet`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChangeEntry {
    pub path: String,
    pub kind: MutationKind,
    pub content_sha256: String,
    pub call_id: String,
    pub mutation_count: u64,
    pub protected_oracle: bool,
}

/// Deterministic cumulative change set folded from workspace mutation receipts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChangeSet {
    pub entries: BTreeMap<String, ChangeEntry>,
    pub uncertain_paths: BTreeSet<String>,
    pub protected_touches: Vec<String>,
    pub change_set_sha256: String,
}

impl ChangeSet {
    /// An empty, clean change set whose digest is [`EMPTY_CHANGE_SET_HASH`].
    pub fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
            uncertain_paths: BTreeSet::new(),
            protected_touches: Vec::new(),
            change_set_sha256: EMPTY_CHANGE_SET_HASH.to_owned(),
        }
    }

    /// Fold structured mutation receipts using the default protected-path policy.
    pub fn from_receipts(receipts: &[MutationReceipt]) -> Self {
        Self::from_receipts_with_policy(receipts, &ProtectedPathPolicy::default())
    }

    /// Fold structured mutation receipts using a caller-supplied protected-path
    /// policy.
    pub fn from_receipts_with_policy(
        receipts: &[MutationReceipt],
        policy: &ProtectedPathPolicy,
    ) -> Self {
        let mut entries: BTreeMap<String, ChangeEntry> = BTreeMap::new();
        let mut uncertain_paths: BTreeSet<String> = BTreeSet::new();

        for receipt in receipts {
            match receipt.outcome {
                MutationReceiptOutcome::NoEffect => {}
                MutationReceiptOutcome::Uncertain => {
                    let key = uncertain_key(receipt.path.as_deref(), &receipt.call_id);
                    uncertain_paths.insert(key);
                }
                MutationReceiptOutcome::Applied => {
                    let Some(canon_path) = receipt.path.as_deref().and_then(canonical_key) else {
                        let key = uncertain_key(receipt.path.as_deref(), &receipt.call_id);
                        uncertain_paths.insert(key);
                        continue;
                    };
                    let Some(kind) = receipt.kind else {
                        uncertain_paths.insert(canon_path);
                        continue;
                    };
                    let new_hash = receipt
                        .content_sha256
                        .as_deref()
                        .filter(|hash| !hash.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            sha256_hex(format!("{}:{}", receipt.call_id, canon_path).as_bytes())
                        });
                    let protected = policy.is_protected(&canon_path);
                    match entries.get_mut(&canon_path) {
                        Some(existing) => {
                            existing.kind = fold_mutation_kind(existing.kind, kind);
                            existing.content_sha256 = sha256_hex(
                                format!(
                                    "{}:{}:{}",
                                    existing.content_sha256, new_hash, receipt.call_id
                                )
                                .as_bytes(),
                            );
                            existing.call_id = receipt.call_id.clone();
                            existing.mutation_count = existing.mutation_count.saturating_add(1);
                            existing.protected_oracle |= protected;
                        }
                        None => {
                            entries.insert(
                                canon_path.clone(),
                                ChangeEntry {
                                    path: canon_path,
                                    kind,
                                    content_sha256: new_hash,
                                    call_id: receipt.call_id.clone(),
                                    mutation_count: 1,
                                    protected_oracle: protected,
                                },
                            );
                        }
                    }
                }
            }
        }

        let mut protected_set: BTreeSet<String> = entries
            .values()
            .filter(|entry| entry.protected_oracle)
            .map(|entry| entry.path.clone())
            .collect();
        for uncertain in &uncertain_paths {
            if policy.is_protected(uncertain) {
                protected_set.insert(uncertain.clone());
            }
        }
        let protected_touches: Vec<String> = protected_set.into_iter().collect();

        let change_set_sha256 = if entries.is_empty() && uncertain_paths.is_empty() {
            EMPTY_CHANGE_SET_HASH.to_owned()
        } else {
            let payload = json!({
                "entries": entries.values().collect::<Vec<_>>(),
                "uncertain_paths": uncertain_paths,
            });
            sha256_hex(&serde_json::to_vec(&payload).expect("change set serializes"))
        };

        Self {
            entries,
            uncertain_paths,
            protected_touches,
            change_set_sha256,
        }
    }

    /// Deterministically fold workspace mutation receipts (`write` / `edit`
    /// `action`, `effect_started`, and `tool_result` events) from journal rows.
    pub fn from_journal_events(events: &[JournalEvent]) -> Self {
        Self::from_journal_events_with_policy(events, &ProtectedPathPolicy::default())
    }

    /// Deterministically fold workspace mutation receipts from journal rows with
    /// an explicit protected-path policy.
    pub fn from_journal_events_with_policy(
        events: &[JournalEvent],
        policy: &ProtectedPathPolicy,
    ) -> Self {
        let receipts = extract_mutation_receipts(events);
        Self::from_receipts_with_policy(&receipts, policy)
    }

    /// Whether any workspace mutation receipt was in-doubt or unverified.
    pub fn has_uncertain(&self) -> bool {
        !self.uncertain_paths.is_empty()
    }

    /// Whether all observed mutations settled cleanly with no uncertain paths.
    pub fn is_clean(&self) -> bool {
        self.uncertain_paths.is_empty()
    }

    /// Whether the change set contains neither verified entries nor uncertain
    /// paths.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.uncertain_paths.is_empty()
    }

    /// The deterministic SHA-256 digest of this change set.
    pub fn digest(&self) -> &str {
        &self.change_set_sha256
    }

    /// Canonical relative paths touched by verified applied mutations, in
    /// deterministic sorted order.
    pub fn touched_paths(&self) -> Vec<&str> {
        self.entries.keys().map(String::as_str).collect()
    }

    /// Whether any touched or uncertain path is a protected oracle/test/gate
    /// surface.
    pub fn has_protected_touches(&self) -> bool {
        !self.protected_touches.is_empty()
    }
}

fn fold_mutation_kind(previous: MutationKind, next: MutationKind) -> MutationKind {
    match (previous, next) {
        (MutationKind::Create, MutationKind::Modify) => MutationKind::Create,
        (MutationKind::Create, MutationKind::Create) => MutationKind::Create,
        (_, MutationKind::Delete) => MutationKind::Delete,
        (MutationKind::Delete, MutationKind::Create) => MutationKind::Modify,
        (_, other) => other,
    }
}

fn uncertain_key(raw_path: Option<&str>, call_id: &str) -> String {
    match raw_path.and_then(canonical_key) {
        Some(canon) => canon,
        None => match raw_path.filter(|path| !path.trim().is_empty()) {
            Some(raw) => raw.to_owned(),
            None if !call_id.is_empty() => format!("<unknown:{call_id}>"),
            None => "<unknown>".to_owned(),
        },
    }
}

struct PendingJournalMutation<'a> {
    call_id: String,
    tool: Option<String>,
    action: Option<&'a JournalEvent>,
    started: bool,
    terminal_results: Vec<&'a JournalEvent>,
    path: Option<String>,
    conflicting: bool,
}

fn extract_mutation_receipts(events: &[JournalEvent]) -> Vec<MutationReceipt> {
    let mut order: Vec<String> = Vec::new();
    let mut calls: BTreeMap<String, PendingJournalMutation<'_>> = BTreeMap::new();
    let mut extra_uncertain: Vec<MutationReceipt> = Vec::new();

    for (index, event) in events.iter().enumerate() {
        let Some(kind) = event.kind() else {
            continue;
        };
        if !matches!(kind, "action" | "effect_started" | "tool_result") {
            continue;
        }
        let tool = journal_tool(event);
        let call_id = event
            .get("call_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());

        let is_known_call = call_id.is_some_and(|id| calls.contains_key(id));
        let is_mutation = tool.is_some_and(is_workspace_mutation) || is_known_call;
        if !is_mutation {
            continue;
        }

        let Some(call_id) = call_id else {
            let seq = event.n().unwrap_or(index as u64);
            let fallback_id = format!("orphan:{kind}:{seq}");
            let path = extract_path(None, Some(event));
            extra_uncertain.push(MutationReceipt::uncertain(
                fallback_id,
                tool.unwrap_or("unknown"),
                path,
            ));
            continue;
        };

        let entry = calls.entry(call_id.to_owned()).or_insert_with(|| {
            order.push(call_id.to_owned());
            PendingJournalMutation {
                call_id: call_id.to_owned(),
                tool: None,
                action: None,
                started: false,
                terminal_results: Vec::new(),
                path: None,
                conflicting: false,
            }
        });

        if let Some(observed_tool) = tool {
            match &entry.tool {
                Some(existing) if existing != observed_tool => {
                    entry.conflicting = true;
                }
                None => entry.tool = Some(observed_tool.to_owned()),
                _ => {}
            }
        }

        if let Some(found_path) = extract_path(entry.action, Some(event)) {
            match &entry.path {
                Some(existing) if existing != &found_path && kind == "action" => {
                    entry.conflicting = true;
                }
                None => entry.path = Some(found_path),
                _ => {}
            }
        }

        match kind {
            "action" => {
                if entry.action.is_some() {
                    entry.conflicting = true;
                } else {
                    entry.action = Some(event);
                }
            }
            "effect_started" => {
                entry.started = true;
            }
            "tool_result" => {
                entry.terminal_results.push(event);
            }
            _ => {}
        }
    }

    let mut receipts = Vec::with_capacity(order.len() + extra_uncertain.len());
    for call_id in order {
        let pending = calls.remove(&call_id).expect("call exists in order");
        let tool_name = pending.tool.unwrap_or_else(|| "write".to_owned());
        if pending.conflicting || pending.terminal_results.len() != 1 {
            receipts.push(MutationReceipt::uncertain(
                pending.call_id,
                tool_name,
                pending.path,
            ));
            continue;
        }

        let result = pending.terminal_results[0];
        let path = pending
            .path
            .or_else(|| extract_path(pending.action, Some(result)));
        let status = result.get("status").and_then(Value::as_str);
        let executed = result.get("executed").and_then(Value::as_bool);
        let error_kind = result.get("error_kind").and_then(Value::as_str);

        if matches!(status, Some("uncertain" | "running")) || error_kind == Some("uncertain") {
            receipts.push(MutationReceipt::uncertain(pending.call_id, tool_name, path));
            continue;
        }

        let explicit_no_effect = matches!(
            status,
            Some("denied" | "rejected" | "not_started" | "aborted" | "not_executed" | "dry_run")
        ) || (status == Some("failed") && executed == Some(false));

        if explicit_no_effect && executed == Some(false) {
            receipts.push(MutationReceipt::no_effect(pending.call_id, tool_name, path));
            continue;
        }

        if status == Some("succeeded") && executed == Some(true) && pending.action.is_some() {
            let Some(canon_path) = path.as_deref().and_then(canonical_key) else {
                receipts.push(MutationReceipt::uncertain(pending.call_id, tool_name, path));
                continue;
            };
            let mutation_kind = infer_mutation_kind(&tool_name, pending.action, result);
            let content_sha256 =
                infer_content_hash(&tool_name, &pending.call_id, pending.action, result);
            receipts.push(MutationReceipt::applied(
                pending.call_id,
                tool_name,
                canon_path,
                mutation_kind,
                content_sha256,
            ));
        } else {
            receipts.push(MutationReceipt::uncertain(pending.call_id, tool_name, path));
        }
    }

    receipts.extend(extra_uncertain);
    receipts
}

fn journal_tool(event: &JournalEvent) -> Option<&str> {
    ["tool", "name"]
        .into_iter()
        .filter_map(|key| event.get(key).and_then(Value::as_str))
        .max_by_key(|tool| is_workspace_mutation(tool))
}

fn extract_path(action: Option<&JournalEvent>, event: Option<&JournalEvent>) -> Option<String> {
    for source in [action, event].into_iter().flatten() {
        if let Some(path) = source
            .get("arguments")
            .and_then(|args| args.get("path"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            return Some(path.to_owned());
        }
    }
    for source in [event, action].into_iter().flatten() {
        if let Some(path) = source
            .get("meta")
            .and_then(|meta| meta.get("path"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            return Some(path.to_owned());
        }
        if let Some(text) = source.get("text").and_then(Value::as_str) {
            if let Some(first_line) = text.lines().next() {
                if let Some(rest) = first_line
                    .strip_prefix("wrote ")
                    .or_else(|| first_line.strip_prefix("edited "))
                {
                    let candidate = rest.trim();
                    if !candidate.is_empty() {
                        return Some(candidate.to_owned());
                    }
                }
            }
        }
    }
    None
}

fn infer_mutation_kind(
    tool: &str,
    action: Option<&JournalEvent>,
    result: &JournalEvent,
) -> MutationKind {
    for source in [Some(result), action].into_iter().flatten() {
        if let Some(kind) = source
            .get("mutation_kind")
            .and_then(Value::as_str)
            .and_then(MutationKind::parse)
        {
            return kind;
        }
    }
    let diff = result
        .get("meta")
        .and_then(|meta| meta.get("diff"))
        .and_then(Value::as_str)
        .or_else(|| {
            result
                .get("text")
                .and_then(Value::as_str)
                .and_then(|text| text.split_once('\n').map(|(_, rest)| rest))
        });
    if let Some(diff) = diff {
        if diff.lines().any(|line| line.trim() == "+++ /dev/null") {
            return MutationKind::Delete;
        }
        if diff
            .lines()
            .any(|line| line.trim() == "--- /dev/null" || line.starts_with("@@ -0,0 "))
        {
            return MutationKind::Create;
        }
    }
    if tool == "write" {
        let expected = action
            .and_then(|ev| ev.get("arguments"))
            .and_then(|args| args.get("expected"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if expected.is_empty() {
            return MutationKind::Create;
        }
    }
    MutationKind::Modify
}

fn infer_content_hash(
    tool: &str,
    call_id: &str,
    action: Option<&JournalEvent>,
    result: &JournalEvent,
) -> String {
    if let Some(hash) = result
        .get("meta")
        .and_then(|meta| meta.get("content_sha256"))
        .and_then(Value::as_str)
        .filter(|hash| !hash.is_empty())
    {
        return hash.to_owned();
    }
    if tool == "write" {
        if let Some(content) = action
            .and_then(|ev| ev.get("arguments"))
            .and_then(|args| args.get("content"))
            .and_then(Value::as_str)
        {
            return sha256_hex(content.as_bytes());
        }
    }
    if let Some(args) = action.and_then(|ev| ev.get("arguments")) {
        let diff = result
            .get("meta")
            .and_then(|meta| meta.get("diff"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let payload = json!({
            "tool": tool,
            "arguments": args,
            "diff": diff,
        });
        return sha256_hex(&serde_json::to_vec(&payload).expect("mutation payload serializes"));
    }
    if let Some(text) = result.get("text").and_then(Value::as_str) {
        return sha256_hex(format!("{call_id}:{text}").as_bytes());
    }
    sha256_hex(call_id.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn journal_event(kind: &str, n: u64, fields: Value) -> JournalEvent {
        let mut map = fields.as_object().cloned().unwrap_or_default();
        map.insert("kind".into(), json!(kind));
        map.insert("n".into(), json!(n));
        map.insert("ts".into(), json!(0.0));
        JournalEvent { fields: map }
    }

    #[test]
    fn empty_change_set_matches_empty_hash() {
        let cs = ChangeSet::empty();
        assert!(cs.is_empty());
        assert!(cs.is_clean());
        assert!(!cs.has_uncertain());
        assert_eq!(cs.digest(), EMPTY_CHANGE_SET_HASH);
        assert_eq!(
            ChangeSet::from_journal_events(&[]).digest(),
            EMPTY_CHANGE_SET_HASH
        );
    }

    #[test]
    fn deterministic_fold_from_write_and_edit_journal_rows() {
        let events = vec![
            journal_event(
                "action",
                1,
                json!({
                    "call_id": "c1",
                    "tool": "write",
                    "arguments": {"path": "./src\\lib.rs", "content": "pub fn a() {}\n"},
                    "executed": false,
                }),
            ),
            journal_event(
                "effect_started",
                2,
                json!({"call_id": "c1", "tool": "write", "action_id": "ev:1", "executed": true}),
            ),
            journal_event(
                "tool_result",
                3,
                json!({
                    "call_id": "c1",
                    "tool": "write",
                    "status": "succeeded",
                    "executed": true,
                    "action_id": "ev:1",
                    "text": "wrote src/lib.rs\n",
                }),
            ),
            journal_event(
                "action",
                4,
                json!({
                    "call_id": "c2",
                    "tool": "edit",
                    "arguments": {"path": "src/lib.rs", "old_str": "a()", "new_str": "b()"},
                    "executed": false,
                }),
            ),
            journal_event(
                "tool_result",
                5,
                json!({
                    "call_id": "c2",
                    "tool": "edit",
                    "status": "succeeded",
                    "executed": true,
                    "action_id": "ev:4",
                    "text": "edited src/lib.rs\n",
                }),
            ),
        ];

        let first = ChangeSet::from_journal_events(&events);
        let second = ChangeSet::from_journal_events(&events);
        assert_eq!(first, second);
        assert!(first.is_clean());
        assert!(!first.has_uncertain());
        assert_eq!(first.touched_paths(), vec!["src/lib.rs"]);
        let entry = &first.entries["src/lib.rs"];
        assert_eq!(entry.kind, MutationKind::Create);
        assert_eq!(entry.mutation_count, 2);
        assert_eq!(entry.call_id, "c2");
        assert!(!entry.protected_oracle);
        assert!(first.protected_touches.is_empty());
        assert_ne!(first.digest(), EMPTY_CHANGE_SET_HASH);

        // A subsequent edit changes the digest.
        let mut with_third = events;
        with_third.push(journal_event(
            "action",
            6,
            json!({
                "call_id": "c3",
                "tool": "edit",
                "arguments": {"path": "src/lib.rs", "old_str": "b()", "new_str": "c()"},
                "executed": false,
            }),
        ));
        with_third.push(journal_event(
            "tool_result",
            7,
            json!({
                "call_id": "c3",
                "tool": "edit",
                "status": "succeeded",
                "executed": true,
                "action_id": "ev:6",
                "text": "edited src/lib.rs\n",
            }),
        ));
        let updated = ChangeSet::from_journal_events(&with_third);
        assert_ne!(first.digest(), updated.digest());
    }

    #[test]
    fn no_effect_receipts_do_not_dirty_change_set() {
        let events = vec![
            journal_event(
                "action",
                1,
                json!({
                    "call_id": "c1",
                    "tool": "write",
                    "arguments": {"path": "src/lib.rs", "content": "x"},
                    "executed": false,
                }),
            ),
            journal_event(
                "tool_result",
                2,
                json!({
                    "call_id": "c1",
                    "tool": "write",
                    "status": "denied",
                    "executed": false,
                    "action_id": "ev:1",
                }),
            ),
            journal_event(
                "action",
                3,
                json!({
                    "call_id": "c2",
                    "tool": "edit",
                    "arguments": {"path": "src/lib.rs", "old_str": "x", "new_str": "y"},
                    "executed": false,
                }),
            ),
            journal_event(
                "tool_result",
                4,
                json!({
                    "call_id": "c2",
                    "tool": "edit",
                    "status": "failed",
                    "executed": false,
                    "action_id": "ev:3",
                }),
            ),
        ];

        let cs = ChangeSet::from_journal_events(&events);
        assert!(cs.is_empty());
        assert!(cs.is_clean());
        assert_eq!(cs.digest(), EMPTY_CHANGE_SET_HASH);
    }

    #[test]
    fn uncertain_mutations_fail_closed_into_uncertain_paths() {
        // Case 1: effect_started without terminal tool_result (in-doubt).
        let unfinished = vec![
            journal_event(
                "action",
                1,
                json!({
                    "call_id": "c1",
                    "tool": "write",
                    "arguments": {"path": "src/main.rs", "content": "fn main() {}"},
                    "executed": false,
                }),
            ),
            journal_event(
                "effect_started",
                2,
                json!({"call_id": "c1", "tool": "write", "action_id": "ev:1", "executed": true}),
            ),
        ];
        let cs_unfinished = ChangeSet::from_journal_events(&unfinished);
        assert!(cs_unfinished.has_uncertain());
        assert!(!cs_unfinished.is_clean());
        assert!(cs_unfinished.uncertain_paths.contains("src/main.rs"));
        assert_ne!(cs_unfinished.digest(), EMPTY_CHANGE_SET_HASH);

        // Case 2: explicit uncertain terminal receipt.
        let explicit = vec![
            journal_event(
                "action",
                1,
                json!({
                    "call_id": "c2",
                    "tool": "edit",
                    "arguments": {"path": "src/lib.rs", "old_str": "a", "new_str": "b"},
                    "executed": false,
                }),
            ),
            journal_event(
                "tool_result",
                2,
                json!({
                    "call_id": "c2",
                    "tool": "edit",
                    "status": "uncertain",
                    "error_kind": "uncertain",
                    "executed": true,
                    "action_id": "ev:1",
                }),
            ),
        ];
        let cs_explicit = ChangeSet::from_journal_events(&explicit);
        assert!(cs_explicit.has_uncertain());
        assert!(cs_explicit.uncertain_paths.contains("src/lib.rs"));
        assert!(cs_explicit.entries.is_empty());
    }

    #[test]
    fn protected_oracle_paths_are_detected_and_surfaced() {
        let protected = [
            "tests/integration.rs",
            "crates/kepik-core/tests/anti_slop_register.rs",
            "crates/kepik-core/src/quality/change_set_test.rs",
            "crates/kepik-core/src/engine/tests_m8a.rs",
            ".github/workflows/ci.yml",
            "docs/research/slop/mechanism-register.json",
            "docs/research/slop/symptom-matrix.json",
            "docs/research/slop/../slop/mechanism-register.json",
            "./CLAUDE.md",
            "Cargo.lock",
        ];
        for path in protected {
            assert!(
                is_protected_oracle_path(path),
                "expected protected oracle path: {path}"
            );
        }

        let unprotected = [
            "crates/kepik-core/src/quality/change_set.rs",
            "crates/kepik-core/src/lib.rs",
            "src/test_helpers.rs",
            "README.md",
        ];
        for path in unprotected {
            assert!(
                !is_protected_oracle_path(path),
                "unexpected protected classification: {path}"
            );
        }

        let receipts = vec![
            MutationReceipt::applied(
                "c1",
                "edit",
                "crates/kepik-core/src/lib.rs",
                MutationKind::Modify,
                "1".repeat(64),
            ),
            MutationReceipt::applied(
                "c2",
                "edit",
                "docs/research/slop/mechanism-register.json",
                MutationKind::Modify,
                "2".repeat(64),
            ),
            MutationReceipt::applied(
                "c3",
                "write",
                "tests/new_test.rs",
                MutationKind::Create,
                "3".repeat(64),
            ),
            MutationReceipt::uncertain("c4", "edit", Some("CLAUDE.md".to_owned())),
        ];
        let cs = ChangeSet::from_receipts(&receipts);
        assert!(cs.has_protected_touches());
        assert_eq!(
            cs.protected_touches,
            vec![
                "CLAUDE.md",
                "docs/research/slop/mechanism-register.json",
                "tests/new_test.rs",
            ]
        );
    }

    #[test]
    fn a_settled_write_outside_the_project_is_certain() {
        let changes = |path: &str, status: &str| {
            ChangeSet::from_journal_events(&[
                journal_event(
                    "action",
                    1,
                    json!({"call_id": "c1", "tool": "write",
                        "arguments": {"path": path, "content": "x"}}),
                ),
                journal_event(
                    "tool_result",
                    2,
                    json!({"call_id": "c1", "tool": "write", "status": status, "executed": true}),
                ),
            ])
        };
        for (path, key) in [
            (r"c:\notes\.\new\..\a.md", "C:/notes/a.md"),
            ("/srv/notes/a.md", "/srv/notes/a.md"),
        ] {
            let settled = changes(path, "succeeded");
            assert!(settled.is_clean(), "{path}");
            assert_eq!(settled.touched_paths(), [key]);
            assert!(!settled.has_protected_touches());
            // The outcome still decides. An unknown one stays unknown.
            let unknown = changes(path, "uncertain");
            assert!(unknown.uncertain_paths.contains(key));
            assert!(unknown.entries.is_empty());
        }
        for path in [
            "C:a.md",
            "//server/share/a.md",
            r"\\?\C:\a.md",
            "/../a.md",
            "C:/",
        ] {
            assert!(changes(path, "succeeded").has_uncertain(), "{path}");
        }
        for path in [
            r"C:\work\kepik\.github\workflows\ci.yml",
            "/home/me/kepik/docs/research/slop/symptom-matrix.json",
            "/home/me/kepik/tests/a.rs",
            "C:/work/kepik/CLAUDE.md",
        ] {
            assert!(is_protected_oracle_path(path), "{path}");
        }
    }

    #[test]
    fn delete_and_create_mutation_kinds_are_tracked() {
        let receipts = vec![
            MutationReceipt::applied(
                "c1",
                "write",
                "src/new.rs",
                MutationKind::Create,
                "a".repeat(64),
            ),
            MutationReceipt::applied(
                "c2",
                "edit",
                "src/old.rs",
                MutationKind::Delete,
                "b".repeat(64),
            ),
        ];
        let cs = ChangeSet::from_receipts(&receipts);
        assert_eq!(cs.entries["src/new.rs"].kind, MutationKind::Create);
        assert_eq!(cs.entries["src/old.rs"].kind, MutationKind::Delete);
    }
}

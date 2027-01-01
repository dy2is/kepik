//! Purely callable, bounded proactive context discovery/hydration. This module
//! is intentionally not wired into engine prompt preparation: callers must
//! explicitly supply a workspace, prompt, working set, and session FileSlate.
use super::file_slate::FileSlate;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const MAX_INJECTED_CHARS: usize = 40_000;
pub const MAX_PER_FILE_CHARS: usize = 12_000;
pub const MAX_FILES: usize = 5;
pub const MAX_DISCOVERABLE_BYTES: u64 = 250_000;
const MAX_SEARCH_DEPTH: usize = 4;
const MAX_SCANNED_FILES: usize = 1000;
const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".venv",
    "venv",
    "node_modules",
    "target",
    "__pycache__",
    ".idea",
    ".vscode",
    ".gradle",
    ".gradle_user_home",
    "build",
];
const IGNORED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "svg", "so", "dylib", "dll", "exe", "bin", "pyc",
    "class", "zip", "tar", "gz", "7z", "apk", "jar", "a", "o", "lock", "sqlite", "sqlite3", "db",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HydratedFile {
    pub relative_path: String,
    pub block: String,
}
pub struct ContextEngine {
    cwd: PathBuf,
    working_set: Vec<String>,
}
impl ContextEngine {
    pub fn new(cwd: &Path) -> std::io::Result<Self> {
        Ok(Self {
            cwd: fs::canonicalize(cwd)?,
            working_set: Vec::new(),
        })
    }
    pub fn set_working_set(&mut self, paths: Vec<String>) {
        self.working_set = paths;
    }
    pub fn discover_relevant_files(&self, prompt: &str, max_files: usize) -> Vec<PathBuf> {
        let cap = max_files.min(MAX_FILES);
        if cap == 0 {
            return Vec::new();
        }
        let mut candidates = Vec::<PathBuf>::new();
        let mut seen = HashSet::<PathBuf>::new();
        fn add_candidate(
            cwd: &Path,
            path: &Path,
            candidates: &mut Vec<PathBuf>,
            seen: &mut HashSet<PathBuf>,
        ) {
            let Ok(resolved) = path.canonicalize() else {
                return;
            };
            if !resolved.starts_with(cwd) || !resolved.is_file() {
                return;
            }
            if resolved.components().any(|part| {
                IGNORED_DIRS
                    .iter()
                    .any(|ignored| part.as_os_str() == *ignored)
            }) {
                return;
            }
            let Some(ext) = resolved.extension().and_then(|ext| ext.to_str()) else {
                return;
            };
            if IGNORED_EXTENSIONS
                .iter()
                .any(|ignored| ext.eq_ignore_ascii_case(ignored))
            {
                return;
            }
            if fs::metadata(&resolved)
                .map(|m| m.len() > MAX_DISCOVERABLE_BYTES)
                .unwrap_or(true)
            {
                return;
            }
            if seen.insert(resolved.clone()) {
                candidates.push(resolved)
            }
        }
        for token in prompt.split_whitespace() {
            let raw = token.trim_matches(|ch: char| {
                matches!(ch, '`' | '\'' | '"' | ',' | ':' | ';' | '(' | ')')
            });
            if !has_extension(raw) {
                continue;
            }
            let path = Path::new(raw);
            if !path.is_absolute() && !raw.starts_with("..") {
                let direct = self.cwd.join(path);
                if direct.is_file() {
                    add_candidate(&self.cwd, &direct, &mut candidates, &mut seen)
                } else {
                    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                        continue;
                    };
                    if name.len() <= 3 {
                        continue;
                    }
                    let mut scanned = 0;
                    let mut stack = std::collections::VecDeque::from([(self.cwd.clone(), 0_usize)]);
                    while let Some((directory, depth)) = stack.pop_front() {
                        let Ok(entries) = fs::read_dir(&directory) else {
                            continue;
                        };
                        // Deterministic traversal: `read_dir` order is
                        // filesystem-dependent, so a same-named match could
                        // surface different files (and therefore a different
                        // rendered `<active-context>` block) between runs.
                        // Sort by file name before walking (G2: cache-stable
                        // context must not depend on directory enumeration).
                        let mut entries: Vec<_> = entries.flatten().collect();
                        entries.sort_by_key(|entry| entry.file_name());
                        for entry in entries {
                            let path = entry.path();
                            let Ok(meta) = fs::symlink_metadata(&path) else {
                                continue;
                            };
                            if meta.file_type().is_symlink() {
                                continue;
                            }
                            if meta.is_dir() {
                                let dirname = entry.file_name();
                                if depth < MAX_SEARCH_DEPTH
                                    && !dirname.to_string_lossy().starts_with('.')
                                    && !IGNORED_DIRS.iter().any(|ignored| dirname == *ignored)
                                {
                                    stack.push_back((path, depth + 1));
                                }
                            } else {
                                scanned += 1;
                                if entry.file_name() == name {
                                    add_candidate(&self.cwd, &path, &mut candidates, &mut seen);
                                    if candidates.len() >= cap {
                                        break;
                                    }
                                }
                                if scanned >= MAX_SCANNED_FILES {
                                    break;
                                }
                            }
                        }
                        if candidates.len() >= cap || scanned >= MAX_SCANNED_FILES {
                            break;
                        }
                    }
                }
            }
            if candidates.len() >= cap {
                break;
            }
        }
        if candidates.len() < cap {
            if let Ok(output) = Command::new("git")
                .args(["status", "--porcelain", "-uno"])
                .current_dir(&self.cwd)
                .output()
            {
                if output.status.success() {
                    for line in String::from_utf8_lossy(&output.stdout).lines() {
                        if let Some(path) = line.split_whitespace().last() {
                            add_candidate(
                                &self.cwd,
                                &self.cwd.join(path),
                                &mut candidates,
                                &mut seen,
                            );
                            if candidates.len() >= cap {
                                break;
                            }
                        }
                    }
                }
            }
        }
        if candidates.len() < cap {
            for path in &self.working_set {
                let path = Path::new(path);
                let resolved = if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    self.cwd.join(path)
                };
                add_candidate(&self.cwd, &resolved, &mut candidates, &mut seen);
                if candidates.len() >= cap {
                    break;
                }
            }
        }
        candidates.truncate(cap);
        candidates
    }

    pub fn hydrate_into_slate(
        &self,
        files: &[PathBuf],
        slate: Option<&mut FileSlate>,
    ) -> Vec<HydratedFile> {
        let mut output = Vec::new();
        let mut total = 0_usize;
        let mut slate = slate;
        for original in files.iter().take(MAX_FILES) {
            if total >= MAX_INJECTED_CHARS {
                break;
            }
            let Ok(path) = original.canonicalize() else {
                continue;
            };
            if !path.starts_with(&self.cwd) || !path.is_file() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let relative = path
                .strip_prefix(&self.cwd)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| path.to_string_lossy().into_owned());
            let lines = raw.lines().collect::<Vec<_>>();
            let is_large = raw.chars().count() > MAX_PER_FILE_CHARS;
            let take = if is_large {
                lines.len().min(200)
            } else {
                lines.len()
            };
            let served = &lines[..take];
            let numbered = served
                .iter()
                .enumerate()
                .map(|(i, line)| format!("{:>5}\t{}", i + 1, line))
                .collect::<Vec<_>>()
                .join("\n");
            let body = served.join("\n");
            if let Some(slate) = slate.as_deref_mut() {
                // Match the Python hydrator: large files register only the
                // injected prefix body, while small files register the full
                // raw body. These paths remain explicitly session-local.
                slate.record_content(Path::new(&relative), if is_large { &body } else { &raw });
            }
            let block = if is_large {
                format!(
                    "--- [proactive context] {relative} (lines 1-{take} of {}) ---\n{numbered}",
                    lines.len()
                )
            } else {
                format!(
                    "--- [proactive context] {relative} ({} lines) ---\n{numbered}",
                    lines.len()
                )
            };
            total += block.chars().count();
            output.push(HydratedFile {
                relative_path: relative,
                block,
            });
        }
        output
    }
    pub fn render_context_block(files: &[HydratedFile]) -> String {
        if files.is_empty() {
            return String::new();
        }
        let mut lines = vec![
            "<active-context>".to_owned(),
            "The following relevant files were proactively loaded into memory.".into(),
            "You ALREADY hold these lines: edit directly or act without calling read().".into(),
            String::new(),
        ];
        for file in files {
            lines.push(file.block.clone());
            lines.push(String::new());
        }
        lines.push("</active-context>".into());
        lines.join("\n")
    }
}
fn has_extension(value: &str) -> bool {
    let Some((_, extension)) = value.rsplit_once('.') else {
        return false;
    };
    !extension.is_empty()
        && extension.len() <= 10
        && extension
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

// ---------------------------------------------------------------------------
// Tier 0 — cache-stable context-projection foundation (F4 substrate).
//
// THE MULTIPLIER (cognitive-architecture research, 12 Nov 2026): cached reads
// cost ~0.1x base, so a byte-stable prefix is the dominant token-efficiency
// lever. Without it every pushed memory block pays full prefill on every
// request. This substrate implements the cache-stability invariant (G2),
// bounded injection budgets (G3) and invalidation amortization (G8) as pure
// projection code: no engine wiring, no effects, no clock input, zero LLM
// overhead (G1). The acceptance criteria are ports of the frozen Python
// oracle, not re-inventions:
//   * h130 prefix-stability metric — kern/context.py:1454-1482;
//   * volatile-tail recall seat   — kern/context.py:1484-1498;
//   * content-hashed work anchor  — kern/workstate.py:2180-2213.
// Critique corrections applied: SINGLE-SLOT supersession (replace the tail
// block in place, never stack), a total tail budget cap, and the suffix
// re-write priced at 1.25x in clear_at_least.
// ---------------------------------------------------------------------------

use super::project_reader::ContextMessage;
use serde_json::Value;
use sha1::{Digest, Sha1};

/// Anchor version length: sha1(body)[:12], exactly as Python render_anchor.
pub const ANCHOR_VERSION_LEN: usize = 12;
/// h130 per-message hash length: sha1(text)[:16], exactly as Python.
pub const PREFIX_HASH_LEN: usize = 16;
/// G3 slot budgets (chars). The Known/Keystone/total caps are owned by the
/// single budget calculator (`context_budget`) and aliased here so there is one
/// source. Recall's LIVE cap is derived by `context_budget::recall_slot_chars`
/// from calibrated C (C10/G1); `RECALL_SLOT_BUDGET_CHARS` below is a DEPRECATED
/// fallback only (the old ~4 chars/token guess) and must not be the live path.
pub const KNOWN_SLOT_BUDGET_CHARS: usize = crate::context_budget::KNOWN_SLOT_CHARS;
/// Deprecated fallback (~4 chars/token). Superseded by
/// `context_budget::recall_slot_chars(available, C)` for the live Recall slot.
pub const RECALL_SLOT_BUDGET_CHARS: usize = 3200;
pub const KEYSTONE_SLOT_BUDGET_CHARS: usize = crate::context_budget::KEYSTONE_SLOT_CHARS;
/// Total volatile-tail cap: stacked injection is full-price every turn, so
/// the tail is bounded as a whole, not only per slot.
pub const TAIL_BUDGET_CHARS: usize = crate::context_budget::TAIL_TOTAL_CHARS;
/// Cache-WRITE price factor: a clear invalidates the suffix, which re-prefills
/// once at 1.25x base (G8 amortization).
pub const CACHE_WRITE_PRICE_FACTOR: f64 = 1.25;

fn sha1_hex(text: &str, len: usize) -> String {
    format!("{:x}", Sha1::digest(text.as_bytes()))[..len].to_owned()
}

/// Deterministic (canonical) JSON serialization for the static prefix:
/// object keys sorted recursively by byte order, compact separators, arrays
/// order-preserving. The workspace enables serde_json `preserve_order`, so
/// plain `to_string` follows insertion order and is NOT byte-stable across
/// equal values built differently — this function closes that hazard (G2).
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            out.push('{');
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*key).clone()).to_string());
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// Content-hashed work anchor — a port of Python `WorkState.render_anchor`
/// (kern/workstate.py:2180-2213). The version is sha1 of the rendered body, so
/// an unchanged objective produces the SAME BYTES on every step: the prompt
/// cache prefix starts here. No wall-clock, no age, no score enters this path;
/// recency is an event number. Budgets below 1200 clamp UP (Python cap rule);
/// over-cap bodies are cut at the cap and the trailing partial line dropped.
pub fn render_anchor(body: &str, budget_chars: usize) -> (String, String) {
    let cap = budget_chars.max(1200);
    let mut text: String = body.chars().take(cap).collect();
    if body.chars().count() > cap {
        if let Some(index) = text.rfind('\n') {
            text.truncate(index);
        }
    }
    let version = sha1_hex(&text, ANCHOR_VERSION_LEN);
    (
        format!("<work-anchor version=\"{version}\">\n{text}\n</work-anchor>"),
        version,
    )
}

/// True when a `<work-anchor>` block's version equals sha1 of its body —
/// detects a volatile/tampered body riding in the static prefix (plan G4:
/// "anchor version equals SHA-1 body").
pub fn anchor_version_is_valid(block: &str) -> bool {
    let Some(rest) = block.strip_prefix("<work-anchor version=\"") else {
        return false;
    };
    let Some((version, rest)) = rest.split_once("\">\n") else {
        return false;
    };
    let Some(body) = rest.strip_suffix("\n</work-anchor>") else {
        return false;
    };
    version.len() == ANCHOR_VERSION_LEN && sha1_hex(body, ANCHOR_VERSION_LEN) == version
}

/// The byte-stable head of a projection: tools → system → anchor (G2).
///
/// Tool definitions are frozen per session: they are sorted by (name,
/// canonical serialization) so caller order cannot perturb bytes, and each
/// definition is canonical-JSON serialized so schema key order cannot either.
/// Availability is masked at the provider layer (allowed_tools/tool_choice),
/// NEVER by removing definitions mid-session. There is no clock input and no
/// mutation API: once built, the prefix bytes cannot drift.
#[derive(Debug, Clone)]
pub struct StaticPrefix {
    messages: Vec<ContextMessage>,
}

impl StaticPrefix {
    /// Two-seat prefix (tools + system) for the degradation floor case
    /// where the ladder actually dropped the anchor: the rebuilt
    /// projection must match the validated pressure view, not silently
    /// re-seat a block the size validation excluded.
    pub fn without_anchor(tools: &[Value], system: &str) -> Self {
        let mut rendered: Vec<(String, String)> = tools
            .iter()
            .map(|tool| {
                (
                    tool.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    canonical_json(tool),
                )
            })
            .collect();
        rendered.sort();
        let tools_text = format!(
            "[{}]",
            rendered
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
        Self {
            messages: vec![
                ContextMessage {
                    role: "system".into(),
                    text: tools_text,
                    ..Default::default()
                },
                ContextMessage {
                    role: "system".into(),
                    text: system.to_owned(),
                    ..Default::default()
                },
            ],
        }
    }

    pub fn new(
        tools: &[Value],
        system: &str,
        anchor_body: &str,
        anchor_budget_chars: usize,
    ) -> Self {
        let mut rendered: Vec<(String, String)> = tools
            .iter()
            .map(|tool| {
                (
                    tool.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    canonical_json(tool),
                )
            })
            .collect();
        rendered.sort();
        let tools_text = format!(
            "[{}]",
            rendered
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
        let (anchor, _version) = render_anchor(anchor_body, anchor_budget_chars);
        Self {
            messages: vec![
                ContextMessage {
                    role: "system".into(),
                    text: tools_text,
                    ..Default::default()
                },
                ContextMessage {
                    role: "system".into(),
                    text: system.to_owned(),
                    ..Default::default()
                },
                ContextMessage {
                    role: "system".into(),
                    text: anchor,
                    ..Default::default()
                },
            ],
        }
    }

    pub fn messages(&self) -> &[ContextMessage] {
        &self.messages
    }
}

/// The volatile tail slots. Exactly ONE slot per kind — single-slot
/// supersession replaces the block in place; literal append would stack
/// keystones/recall at full prefill price every turn (critique correction).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailSlot {
    Known,
    Recall,
    Keystone,
}

/// Bounded volatile tail: all volatile injection (known: headers, recall,
/// keystone/work-state) lives here, strictly trailing the append-only history.
/// Render order is FIXED (Known, Recall, Keystone last) — Python `_tail_recall`
/// seats recall just above a trailing `<work-state>`, and the plan makes the
/// work-state the final message. Per-slot caps truncate over-budget text; a
/// total cap then sheds in fixed priority order known → recall → keystone so
/// the keystone survives longest. Truncation is render-only: the journal keeps
/// the full truth (I7).
#[derive(Debug, Clone)]
pub struct VolatileTail {
    known: Option<String>,
    recall: Option<String>,
    keystone: Option<String>,
    known_cap: usize,
    recall_cap: usize,
    keystone_cap: usize,
    total_cap: usize,
}

impl Default for VolatileTail {
    fn default() -> Self {
        Self::with_budgets(
            KNOWN_SLOT_BUDGET_CHARS,
            RECALL_SLOT_BUDGET_CHARS,
            KEYSTONE_SLOT_BUDGET_CHARS,
            TAIL_BUDGET_CHARS,
        )
    }
}

impl VolatileTail {
    pub fn with_budgets(
        known_cap: usize,
        recall_cap: usize,
        keystone_cap: usize,
        total_cap: usize,
    ) -> Self {
        Self {
            known: None,
            recall: None,
            keystone: None,
            known_cap,
            recall_cap,
            keystone_cap,
            total_cap,
        }
    }

    fn slot(&self, slot: TailSlot) -> &Option<String> {
        match slot {
            TailSlot::Known => &self.known,
            TailSlot::Recall => &self.recall,
            TailSlot::Keystone => &self.keystone,
        }
    }

    fn slot_mut(&mut self, slot: TailSlot) -> &mut Option<String> {
        match slot {
            TailSlot::Known => &mut self.known,
            TailSlot::Recall => &mut self.recall,
            TailSlot::Keystone => &mut self.keystone,
        }
    }

    fn slot_cap(&self, slot: TailSlot) -> usize {
        match slot {
            TailSlot::Known => self.known_cap,
            TailSlot::Recall => self.recall_cap,
            TailSlot::Keystone => self.keystone_cap,
        }
    }

    /// Replace the slot's block IN PLACE (supersession, never append). Text is
    /// truncated to the slot's char budget; whitespace-only content clears the
    /// slot (Python: an empty recall block injects nothing). The total tail cap
    /// is re-enforced after every replacement.
    pub fn set(&mut self, slot: TailSlot, text: &str) {
        let cap = self.slot_cap(slot);
        let trimmed: String = text.chars().take(cap).collect();
        *self.slot_mut(slot) = if trimmed.trim().is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self.enforce_total_cap();
    }

    fn enforce_total_cap(&mut self) {
        let mut excess = self.total_chars().saturating_sub(self.total_cap);
        for slot in [TailSlot::Known, TailSlot::Recall, TailSlot::Keystone] {
            if excess == 0 {
                break;
            }
            let current = self.slot(slot).as_deref().map(|text| text.chars().count());
            if let Some(current) = current {
                let shed = current.min(excess);
                if shed > 0 {
                    let kept = current - shed;
                    let replacement = if kept == 0 {
                        None
                    } else {
                        self.slot(slot)
                            .as_deref()
                            .map(|text| text.chars().take(kept).collect::<String>())
                            // Re-apply the whitespace-only clear from set(): a
                            // shed fragment that is all whitespace injects nothing.
                            .filter(|text| !text.trim().is_empty())
                    };
                    *self.slot_mut(slot) = replacement;
                    excess -= shed;
                }
            }
        }
    }

    /// Total rendered tail chars (the bounded-budget accounting input).
    pub fn total_chars(&self) -> usize {
        [TailSlot::Known, TailSlot::Recall, TailSlot::Keystone]
            .iter()
            .filter_map(|slot| self.slot(*slot).as_deref())
            .map(|text| text.chars().count())
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.total_chars() == 0
    }

    /// Render the occupied slots in FIXED order: Known, Recall, Keystone last.
    pub fn render(&self) -> Vec<ContextMessage> {
        [TailSlot::Known, TailSlot::Recall, TailSlot::Keystone]
            .iter()
            .filter_map(|slot| self.slot(*slot).as_deref())
            .map(|text| ContextMessage {
                role: "system".into(),
                text: text.to_owned(),
                ..Default::default()
            })
            .collect()
    }
}

/// A cache-stable projection: static prefix + append-only history + ONE
/// optional volatile evidence seat + bounded volatile tail. History grows ONLY
/// through `push_history` (append-only by construction); the evidence seat and
/// the tail are superseded in place; the prefix is immutable. The h130 tracker
/// verifies the invariant across turns.
#[derive(Debug, Clone)]
pub struct Projection {
    prefix: StaticPrefix,
    history: Vec<ContextMessage>,
    /// Synthesized episode or its omission banner in messages(), before provider filtering.
    /// No text supplied by a user or tool can claim this position.
    pub(crate) episode_index: Option<usize>,
    /// S1: the single volatile `<execution-evidence>` seat rendered AFTER the
    /// dialogue and BEFORE the tail (Python default layout). It is NOT a
    /// fourth tail slot: it is outside `TAIL_TOTAL_CHARS` (Python's block is
    /// uncapped) but is charged to the pressure-view estimate. Single-slot
    /// semantics: `set_evidence` replaces in place.
    evidence: Option<ContextMessage>,
    tail: VolatileTail,
    /// The authoritative active-turn instruction seat, rendered AFTER the
    /// volatile tail as the final message. Outside the tail total cap
    /// (like evidence) but charged to the pressure estimate. It exists
    /// only when the current turn's user instruction differs from the
    /// anchored session objective, and it survives every fold because it
    /// is re-derived from the journal at assembly time.
    active_instruction: Option<ContextMessage>,
}

impl Projection {
    pub fn new(prefix: StaticPrefix) -> Self {
        Self {
            prefix,
            history: Vec::new(),
            episode_index: None,
            evidence: None,
            tail: VolatileTail::default(),
            active_instruction: None,
        }
    }

    pub(crate) fn mark_next_episode(&mut self) {
        self.episode_index = Some(self.prefix.messages().len() + self.history.len());
    }

    pub fn push_history(&mut self, message: ContextMessage) {
        self.history.push(message);
    }

    /// Seat (or replace in place) the single volatile evidence message.
    pub fn set_evidence(&mut self, message: ContextMessage) {
        self.evidence = Some(message);
    }

    /// Drop the evidence seat (the F4d `drop-evidence` rung's committed form;
    /// the assembler rebuild simply omits it when the rung fired).
    pub fn clear_evidence(&mut self) {
        self.evidence = None;
    }

    pub fn evidence(&self) -> Option<&ContextMessage> {
        self.evidence.as_ref()
    }

    /// Seat (or replace in place) the single active-instruction message.
    pub fn set_active_instruction(&mut self, message: ContextMessage) {
        self.active_instruction = Some(message);
    }

    pub fn active_instruction(&self) -> Option<&ContextMessage> {
        self.active_instruction.as_ref()
    }

    pub fn tail_mut(&mut self) -> &mut VolatileTail {
        &mut self.tail
    }

    pub(super) fn prefix_messages(&self) -> &[ContextMessage] {
        self.prefix.messages()
    }

    pub(super) fn rendered_tail(&self) -> impl Iterator<Item = ContextMessage> + '_ {
        self.tail
            .render()
            .into_iter()
            .chain(self.active_instruction.iter().cloned())
    }

    pub fn static_prefix_len(&self) -> usize {
        self.prefix.messages().len()
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// The full rendered view: prefix, then history, then the evidence seat
    /// (when present), then the volatile tail. `cache_breakpoints`'
    /// `volatile_tail_start` (prefix + history) is exactly the evidence index
    /// when evidence is present, and the first tail slot otherwise.
    pub fn messages(&self) -> Vec<ContextMessage> {
        let mut view = self.prefix.messages().to_vec();
        view.extend_from_slice(&self.history);
        if let Some(evidence) = &self.evidence {
            view.push(evidence.clone());
        }
        view.extend(self.rendered_tail());
        view
    }
}

/// h130 (P8a) prefix-stability report — the KV-cache economics signal. Fields
/// match Python `context_stats['prefix_stable']` exactly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrefixStability {
    pub messages: usize,
    pub total_messages: usize,
    pub prefix_chars: usize,
    pub prefix_ratio: f64,
}

/// Per-message h130 hash: sha1(text utf-8)[:16] hex (Python context.py:1467).
pub fn prefix_message_hash(text: &str) -> String {
    sha1_hex(text, PREFIX_HASH_LEN)
}

/// Python round(x, 3) semantics: correct decimal rounding of the binary
/// double (ties-to-even), NOT (x*1000).round()/1000.
fn round3(value: f64) -> f64 {
    format!("{value:.3}").parse().unwrap_or(0.0)
}

/// Ports Python `ContextManager._prefix_stability` (kern/context.py:1454-1482):
/// sha1 of every message's text, longest common prefix with the hashes kept
/// from the previous projection, expressed in messages and in characters (a
/// prefix the provider can reuse). Read-only telemetry, 0 LLM. A volatile
/// block leaking into the prefix — or a mid-history rewrite — shortens the
/// measured stable span, which is exactly the instability the metric exists
/// to detect.
#[derive(Debug, Default)]
pub struct PrefixStabilityTracker {
    prev_hashes: Vec<String>,
}

impl PrefixStabilityTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, view: &[ContextMessage]) -> PrefixStability {
        self.observe_texts(view.iter().map(|message| message.text.as_str()))
    }

    pub(super) fn observe_texts<'a>(
        &mut self,
        texts: impl Iterator<Item = &'a str>,
    ) -> PrefixStability {
        let mut current = Vec::with_capacity(texts.size_hint().0);
        let mut stable = 0;
        let mut total_chars = 0;
        let mut prefix_chars = 0;
        for text in texts {
            let hash = prefix_message_hash(text);
            let chars = text.chars().count();
            if stable == current.len() && self.prev_hashes.get(stable) == Some(&hash) {
                stable += 1;
                prefix_chars += chars;
            }
            total_chars += chars;
            current.push(hash);
        }
        let prefix_ratio = if total_chars == 0 {
            0.0
        } else {
            round3(prefix_chars as f64 / total_chars as f64)
        };
        self.prev_hashes = current;
        PrefixStability {
            messages: stable,
            total_messages: self.prev_hashes.len(),
            prefix_chars,
            prefix_ratio,
        }
    }
}

/// Cache-breakpoint seats (message indices) for the provider layer: one at the
/// END of the static prefix, one at the volatile-tail boundary (the last
/// history message carries it, so prefix+history stay cached while only the
/// superseded tail re-prefills). Emitting provider cache_control is F6 engine
/// wiring — this helper only places the seats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheBreakpoints {
    pub static_prefix_end: usize,
    pub volatile_tail_start: usize,
}

pub fn cache_breakpoints(projection: &Projection) -> CacheBreakpoints {
    let static_prefix_end = projection.static_prefix_len();
    CacheBreakpoints {
        static_prefix_end,
        volatile_tail_start: static_prefix_end + projection.history_len(),
    }
}

/// G8 amortization accounting for deterministic clearing: clearing old tool
/// results invalidates the cache from the clear point, so the suffix after it
/// re-prefills ONCE at the cache-write price (1.25x base). Clearing is
/// worthwhile only when the cleared tokens strictly outweigh that one
/// rewrite. Pure arithmetic, zero LLM; the clearing ladder itself is a later
/// slice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClearAmortization {
    pub cleared_tokens: u64,
    pub suffix_tokens: u64,
    pub rewrite_cost_tokens: f64,
    pub net_saving_tokens: f64,
    pub worthwhile: bool,
}

pub fn clear_at_least(cleared_tokens: u64, suffix_tokens: u64) -> ClearAmortization {
    let rewrite_cost_tokens = suffix_tokens as f64 * CACHE_WRITE_PRICE_FACTOR;
    let net_saving_tokens = cleared_tokens as f64 - rewrite_cost_tokens;
    ClearAmortization {
        cleared_tokens,
        suffix_tokens,
        rewrite_cost_tokens,
        net_saving_tokens,
        worthwhile: (cleared_tokens as f64) > rewrite_cost_tokens,
    }
}

/// Smallest cleared-token count that strictly outweighs the 1.25x suffix
/// re-write: floor(1.25 × suffix) + 1.
pub fn min_clear_tokens(suffix_tokens: u64) -> u64 {
    (suffix_tokens as f64 * CACHE_WRITE_PRICE_FACTOR).floor() as u64 + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn projection_evidence_seat_is_between_history_and_tail() {
        let prefix = StaticPrefix::new(&[], "system", "anchor body", 200);
        let mut projection = Projection::new(prefix);
        projection.push_history(ContextMessage {
            role: "user".into(),
            text: "dialogue".into(),
            ..Default::default()
        });
        let breakpoints = cache_breakpoints(&projection);
        assert_eq!(breakpoints.volatile_tail_start, 3 + 1);
        projection
            .tail_mut()
            .set(TailSlot::Keystone, "<work-state>\nx\n</work-state>");
        let without = projection.messages();
        assert_eq!(without.len(), 5);
        assert_eq!(without[4].text, "<work-state>\nx\n</work-state>");
        projection.set_evidence(ContextMessage {
            role: "user".into(),
            text: "<execution-evidence>\nrow\n</execution-evidence>".into(),
            ..Default::default()
        });
        let with = projection.messages();
        assert_eq!(with.len(), 6, "single-slot seat, not an append");
        assert_eq!(with[3].text, "dialogue");
        assert!(with[4].text.starts_with("<execution-evidence>"));
        assert_eq!(with[5].text, "<work-state>\nx\n</work-state>");
        assert_eq!(
            cache_breakpoints(&projection).volatile_tail_start,
            4,
            "the breakpoint is exactly the evidence index when present"
        );
        // Supersession replaces in place; clear removes the seat.
        projection.set_evidence(ContextMessage {
            role: "user".into(),
            text: "second".into(),
            ..Default::default()
        });
        assert_eq!(projection.messages().len(), 6);
        assert_eq!(projection.evidence().unwrap().text, "second");
        projection.clear_evidence();
        assert!(projection.evidence().is_none());
        assert_eq!(projection.messages().len(), 5);
    }

    #[test]
    fn prompt_discovery_confines_paths_and_skips_ignored_and_large_files() {
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(root.path().join("app.py"), "x=1\n").unwrap();
        fs::write(root.path().join("data.lock"), "secret").unwrap();
        fs::create_dir(root.path().join("target")).unwrap();
        fs::write(root.path().join("target/ignored.py"), "x").unwrap();
        fs::File::create(root.path().join("oversize.py"))
            .unwrap()
            .set_len(MAX_DISCOVERABLE_BYTES + 1)
            .unwrap();
        fs::write(outside.path().join("secret.py"), "secret").unwrap();
        let engine = ContextEngine::new(root.path()).unwrap();
        let files = engine.discover_relevant_files(
            &format!(
                "inspect app.py data.lock target/ignored.py oversize.py and {}",
                outside.path().join("secret.py").display()
            ),
            5,
        );
        assert_eq!(
            files,
            vec![root.path().join("app.py").canonicalize().unwrap()]
        );
    }
    #[test]
    fn hydration_is_bounded_and_records_only_the_injected_slice() {
        let root = tempdir().unwrap();
        let path = root.path().join("large.py");
        let text = (1..=300)
            .map(|n| format!("line {n} {}", "padding ".repeat(8)))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, &text).unwrap();
        let engine = ContextEngine::new(root.path()).unwrap();
        let mut slate = FileSlate::new(root.path()).unwrap();
        let hydrated = engine.hydrate_into_slate(&[path], Some(&mut slate));
        assert_eq!(hydrated.len(), 1);
        assert!(hydrated[0].block.contains("lines 1-200 of 300"));
        assert!(slate
            .coverage(Path::new("large.py"))
            .contains("held 1-200 of 200 lines"));
        assert!(ContextEngine::render_context_block(&[]).is_empty());
        assert!(ContextEngine::render_context_block(&hydrated).contains("</active-context>"));
    }
}

/// Tier 0 acceptance tests — cache-stable context-projection foundation.
///
/// The h130 expectations are verbatim outputs of the FROZEN Python oracle
/// `kern/context.py:1454-1482` (`ContextManager._prefix_stability`), generated
/// read-only into the evidence dir (`h130-oracle-fixture.json`). Anchor
/// expectations come from `kern/workstate.py:2180-2213` (`render_anchor`).
#[cfg(test)]
mod tier0_tests {
    use super::*;
    use serde_json::json;

    fn msg(text: &str) -> ContextMessage {
        ContextMessage {
            role: "system".into(),
            text: text.into(),
            ..Default::default()
        }
    }

    // Fixture texts — identical to the frozen-oracle fixture generator.
    const ANCHOR: &str = "<work-anchor version=\"abc123def456\">\nobjective: build the tier0 substrate\n</work-anchor>";
    const ANCHOR_BAD: &str = "<work-anchor version=\"abc123def456\">\nobjective: build the tier0 substrate\nts: 2026-11-12T14:00:00Z\n</work-anchor>";
    const SYSTEM: &str = "You are Kern. Tools are frozen for this session.";
    const USER1: &str = "please implement the cache-stable projection";
    const ASST1: &str = "I will start with the serialization rules.";
    const RECALL1: &str = "<recalled memory (deterministic)>\n- note:1 cache reads cost ~0.1x base\n</recalled memory (deterministic)>";
    const STATE1: &str = "<work-state>\ntask t1 active: serialization\n</work-state>";
    const USER2: &str = "now add the metric";
    const ASST2: &str = "The metric is a direct port of h130.";
    const RECALL2: &str = "<recalled memory (deterministic)>\n- note:2 single-slot supersession bounds the tail\n</recalled memory (deterministic)>";
    const STATE2: &str = "<work-state>\ntask t1 done\ntask t2 active: metric\n</work-state>";

    #[test]
    fn canonical_json_sorts_keys_recursively_and_is_insertion_order_independent() {
        let a = json!({"z": 1, "a": {"y": [1, 2], "b": "x"}, "m": null});
        let b = json!({"a": {"b": "x", "y": [1, 2]}, "m": null, "z": 1});
        assert_eq!(canonical_json(&a), canonical_json(&b));
        assert_eq!(
            canonical_json(&a),
            r#"{"a":{"b":"x","y":[1,2]},"m":null,"z":1}"#
        );
        // serde_json runs with preserve_order: plain serialization is NOT
        // insertion-order independent, which is exactly the hazard canonical
        // serialization closes for the static prefix.
        assert_ne!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
    }

    #[test]
    fn canonical_json_preserves_array_order_and_escapes_strings() {
        let value = json!({"arr": [3, 1, 2], "s": "quote\" slash\\ newline\n"});
        assert_eq!(
            canonical_json(&value),
            r#"{"arr":[3,1,2],"s":"quote\" slash\\ newline\n"}"#
        );
        assert_eq!(canonical_json(&json!([])), "[]");
        assert_eq!(canonical_json(&json!({})), "{}");
    }

    #[test]
    fn render_anchor_ports_python_version_hash_and_wrapper() {
        let (block, version) = render_anchor("objective: build the tier0 substrate", 600);
        assert_eq!(version, "31e91518c650");
        assert_eq!(
            block,
            "<work-anchor version=\"31e91518c650\">\nobjective: build the tier0 substrate\n</work-anchor>"
        );
        assert!(anchor_version_is_valid(&block));
        // Unchanged body ⇒ byte-identical block on every call (G2).
        assert_eq!(
            render_anchor("objective: build the tier0 substrate", 600).0,
            block
        );
    }

    #[test]
    fn render_anchor_truncates_at_clamped_cap_and_drops_partial_line() {
        let body = (0..150)
            .map(|i| format!("line {i:03}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (block, version) = render_anchor(&body, 600);
        // Python: cap = max(1200, budget); text[:cap].rsplit("\n", 1)[0].
        assert_eq!(version, "288cd5bc5bc2");
        assert!(block.contains("line 132\n</work-anchor>"));
        assert!(!block.contains("line 133"));
        // No newline in the truncated span: the hard char cut survives.
        let (_, no_newline_version) = render_anchor(&"x".repeat(1500), 600);
        assert_eq!(no_newline_version, "412307887003");
        // Budgets below 1200 clamp UP (Python render_anchor cap rule).
        let (_, clamped_version) = render_anchor("short body", 100);
        assert_eq!(clamped_version, "a3221eea2339");
    }

    #[test]
    fn static_prefix_is_byte_stable_across_tool_and_key_order() {
        let read = json!({"name": "read", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}});
        let exec = json!({"name": "exec", "input_schema": {"type": "object"}});
        let p1 = StaticPrefix::new(
            &[read.clone(), exec.clone()],
            "system text",
            "objective: x",
            600,
        );
        let p2 = StaticPrefix::new(&[exec, read], "system text", "objective: x", 600);
        assert_eq!(p1.messages(), p2.messages());
        // Schema key insertion order cannot perturb the tools block bytes.
        let read_reordered = json!({"input_schema": {"properties": {"path": {"type": "string"}}, "type": "object"}, "name": "read"});
        let p3 = StaticPrefix::new(&[read_reordered], "system text", "objective: x", 600);
        let p4 = StaticPrefix::new(
            &[
                json!({"name": "read", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}}),
            ],
            "system text",
            "objective: x",
            600,
        );
        assert_eq!(p3.messages()[0], p4.messages()[0]);
        // The anchor seat carries a valid content hash.
        assert!(anchor_version_is_valid(&p1.messages()[2].text));
    }

    #[test]
    fn prefix_bytes_stable_across_turns_with_volatile_tail_changes() {
        let prefix = StaticPrefix::new(
            &[json!({"name": "read"})],
            "system",
            "objective: tier0",
            600,
        );
        let mut projection = Projection::new(prefix);
        let mut tracker = PrefixStabilityTracker::new();
        let mut first_prefix: Option<Vec<ContextMessage>> = None;
        let mut prev_history_len = 0_usize;
        for turn in 0..4 {
            projection.push_history(msg(&format!("user turn {turn}")));
            projection.push_history(msg(&format!("assistant turn {turn}")));
            projection.tail_mut().set(
                TailSlot::Recall,
                &format!(
                    "<recalled memory (deterministic)>\n- turn {turn} fact\n</recalled memory (deterministic)>"
                ),
            );
            projection.tail_mut().set(
                TailSlot::Keystone,
                &format!("<work-state>\nturn {turn}\n</work-state>"),
            );
            let view = projection.messages();
            let prefix_now = view[..projection.static_prefix_len()].to_vec();
            if let Some(first) = &first_prefix {
                assert_eq!(&prefix_now, first, "static prefix must be byte-stable");
            } else {
                first_prefix = Some(prefix_now);
            }
            let stability = tracker.observe(&view);
            if turn > 0 {
                // Stable span = static prefix + all history appended BEFORE
                // this turn; the superseded tail is the only volatile part.
                assert_eq!(stability.messages, 3 + prev_history_len);
                assert!(stability.prefix_ratio < 1.0);
            }
            prev_history_len = projection.history_len();
        }
    }

    #[test]
    fn volatile_tail_supersedes_in_place_single_slot() {
        let mut tail = VolatileTail::default();
        tail.set(TailSlot::Recall, "recall v1");
        tail.set(TailSlot::Keystone, "keystone v1");
        tail.set(TailSlot::Recall, "recall v2");
        tail.set(TailSlot::Keystone, "keystone v2");
        tail.set(TailSlot::Recall, "recall v3");
        let rendered = tail.render();
        // Single-slot supersession: five injections, still two blocks.
        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0].text, "recall v3");
        assert_eq!(rendered[1].text, "keystone v2");
        // Whitespace-only content clears the slot (Python: empty block ⇒ no
        // injection), it never renders an empty volatile message.
        tail.set(TailSlot::Recall, "   ");
        assert_eq!(tail.render().len(), 1);
        assert!(tail.render()[0].text.starts_with("keystone"));
    }

    #[test]
    fn volatile_tail_is_bounded_by_slot_and_total_budgets() {
        let mut tail = VolatileTail::default();
        tail.set(TailSlot::Known, &"k".repeat(1000));
        tail.set(TailSlot::Recall, &"r".repeat(10_000));
        tail.set(TailSlot::Keystone, &"s".repeat(5000));
        let rendered = tail.render();
        assert_eq!(rendered[0].text.chars().count(), KNOWN_SLOT_BUDGET_CHARS);
        assert_eq!(rendered[1].text.chars().count(), RECALL_SLOT_BUDGET_CHARS);
        assert_eq!(rendered[2].text.chars().count(), KEYSTONE_SLOT_BUDGET_CHARS);
        assert!(tail.total_chars() <= TAIL_BUDGET_CHARS);
        // A tighter total cap sheds known first, then recall; the keystone
        // survives intact (clearing ladder: keystone survives).
        let mut tight = VolatileTail::with_budgets(400, 3200, 1200, 2000);
        tight.set(TailSlot::Known, &"k".repeat(400));
        tight.set(TailSlot::Recall, &"r".repeat(3200));
        tight.set(TailSlot::Keystone, &"s".repeat(1200));
        assert_eq!(tight.total_chars(), 2000);
        let rendered = tight.render();
        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0].text.chars().count(), 800);
        assert_eq!(rendered[1].text.chars().count(), 1200);
    }

    #[test]
    fn volatile_tail_shed_never_renders_whitespace_only_slot() {
        // The shed path must re-apply the whitespace-only clear that set()
        // applies: a slot shed down to a whitespace-only fragment injects
        // nothing (Python: an empty recall block injects nothing), never an
        // empty volatile system message.
        let mut tail = VolatileTail::with_budgets(400, 3200, 1200, 100);
        tail.set(
            TailSlot::Recall,
            &format!("{}{}", " ".repeat(150), "x".repeat(50)),
        );
        assert!(
            tail.render().iter().all(|m| !m.text.trim().is_empty()),
            "shed must not render a whitespace-only volatile message: {:?}",
            tail.render()
        );
        assert!(tail.is_empty());
        assert_eq!(tail.total_chars(), 0);
    }

    #[test]
    fn tail_render_order_keystone_last_recall_above_it() {
        let mut tail = VolatileTail::default();
        tail.set(TailSlot::Keystone, "<work-state>\ns\n</work-state>");
        tail.set(
            TailSlot::Recall,
            "<recalled memory (deterministic)>\nr\n</recalled memory (deterministic)>",
        );
        tail.set(TailSlot::Known, "known: x");
        let rendered = tail.render();
        assert_eq!(rendered.len(), 3);
        assert!(rendered[0].text.starts_with("known:"));
        assert!(rendered[1].text.starts_with("<recalled"));
        assert!(rendered[2].text.starts_with("<work-state>"));
        // In the full projection the keystone is the FINAL message, matching
        // Python _tail_recall (recall just above a trailing <work-state>).
        let mut projection = Projection::new(StaticPrefix::new(&[], "sys", "obj", 600));
        projection.push_history(msg("user"));
        *projection.tail_mut() = tail;
        let view = projection.messages();
        assert!(view.last().unwrap().text.starts_with("<work-state>"));
        assert!(view[view.len() - 2].text.starts_with("<recalled"));
    }

    #[test]
    fn history_is_append_only_and_extends_stable_prefix() {
        let mut projection = Projection::new(StaticPrefix::new(&[], "sys", "obj", 600));
        let mut tracker = PrefixStabilityTracker::new();
        projection.push_history(msg("u1"));
        projection.push_history(msg("a1"));
        let v1 = projection.messages();
        tracker.observe(&v1);
        projection.push_history(msg("u2"));
        let v2 = projection.messages();
        let stability = tracker.observe(&v2);
        assert_eq!(stability.messages, v1.len());
        assert_eq!(&v2[..v1.len()], &v1[..]);
        assert_eq!(stability.total_messages, v1.len() + 1);
    }

    #[test]
    fn h130_metric_matches_python_oracle_fixture() {
        let view1 = vec![
            msg(ANCHOR),
            msg(SYSTEM),
            msg(USER1),
            msg(ASST1),
            msg(RECALL1),
            msg(STATE1),
        ];
        let view2 = vec![
            msg(ANCHOR),
            msg(SYSTEM),
            msg(USER1),
            msg(ASST1),
            msg(USER2),
            msg(ASST2),
            msg(RECALL2),
            msg(STATE2),
        ];
        let view3 = vec![
            msg(ANCHOR_BAD),
            msg(SYSTEM),
            msg(USER1),
            msg(ASST1),
            msg(USER2),
            msg(ASST2),
            msg(RECALL2),
            msg(STATE2),
        ];
        let mut tracker = PrefixStabilityTracker::new();
        let s1 = tracker.observe(&view1);
        assert_eq!(
            (
                s1.messages,
                s1.total_messages,
                s1.prefix_chars,
                s1.prefix_ratio
            ),
            (0, 6, 0, 0.0)
        );
        let s2 = tracker.observe(&view2);
        assert_eq!(
            (
                s2.messages,
                s2.total_messages,
                s2.prefix_chars,
                s2.prefix_ratio
            ),
            (4, 8, 222, 0.487)
        );
        let s3 = tracker.observe(&view3);
        assert_eq!(
            (
                s3.messages,
                s3.total_messages,
                s3.prefix_chars,
                s3.prefix_ratio
            ),
            (0, 8, 0, 0.0)
        );
        // Per-message sha1[:16] hashes match the frozen oracle exactly.
        let hashes: Vec<String> = view1.iter().map(|m| prefix_message_hash(&m.text)).collect();
        assert_eq!(
            hashes,
            vec![
                "a1e0333f3bab9dad",
                "2b3cf140cd098d61",
                "0b724222a47cf354",
                "a2234c6b792e6042",
                "0ddceba8e0535ad1",
                "55ace36468996cf6",
            ]
        );
        // Empty view on a fresh tracker.
        let mut empty_tracker = PrefixStabilityTracker::new();
        let se = empty_tracker.observe(&[]);
        assert_eq!(
            (
                se.messages,
                se.total_messages,
                se.prefix_chars,
                se.prefix_ratio
            ),
            (0, 0, 0, 0.0)
        );
        // Ratio rounding case from the oracle (1/8 = 0.125).
        let mut rounding_tracker = PrefixStabilityTracker::new();
        rounding_tracker.observe(&[msg("a"), msg(&"b".repeat(7))]);
        let sr = rounding_tracker.observe(&[msg("a"), msg(&"c".repeat(7))]);
        assert_eq!(
            (
                sr.messages,
                sr.total_messages,
                sr.prefix_chars,
                sr.prefix_ratio
            ),
            (1, 2, 1, 0.125)
        );
    }

    #[test]
    fn prefix_count_stops_at_the_first_difference_even_if_the_tail_matches() {
        let mut tracker = PrefixStabilityTracker::new();
        tracker.observe_texts(["🦔é", "old", "tail"].into_iter());
        let changed = tracker.observe_texts(["🦔é", "x", "tail"].into_iter());
        assert_eq!((changed.messages, changed.prefix_chars), (1, 2));
        assert_eq!(changed.total_messages, 3);
        assert_eq!(changed.prefix_ratio, 0.286);
        let shorter = tracker.observe_texts(["🦔é", "x"].into_iter());
        assert_eq!((shorter.messages, shorter.prefix_chars), (2, 3));
        assert_eq!(shorter.prefix_ratio, 1.0);
    }

    #[test]
    fn h130_metric_detects_timestamp_leak_into_prefix() {
        let mut tracker = PrefixStabilityTracker::new();
        let p1 = StaticPrefix::new(
            &[json!({"name": "read"})],
            "system",
            "objective: tier0\nts: 2026-11-12T14:00:00Z",
            600,
        );
        let p2 = StaticPrefix::new(
            &[json!({"name": "read"})],
            "system",
            "objective: tier0\nts: 2026-11-12T14:05:00Z",
            600,
        );
        let v1 = p1.messages().to_vec();
        let v2 = p2.messages().to_vec();
        tracker.observe(&v1);
        let stability = tracker.observe(&v2);
        // tools + system stay stable; the anchor seat (index 2) diverged.
        assert_eq!(stability.messages, 2);
        assert_ne!(v1[2].text, v2[2].text);
        assert!(stability.prefix_ratio < 1.0);
    }

    #[test]
    fn h130_metric_detects_mid_history_rewrite() {
        let prefix = StaticPrefix::new(&[], "sys", "obj", 600);
        let mut base = prefix.messages().to_vec();
        base.extend([msg("u1"), msg("a1"), msg("tail")]);
        let mut rewritten = prefix.messages().to_vec();
        rewritten.extend([msg("u1"), msg("a1 EDITED"), msg("tail")]);
        let mut tracker = PrefixStabilityTracker::new();
        tracker.observe(&base);
        let stability = tracker.observe(&rewritten);
        // 3 prefix messages + u1; the rewrite breaks stability at a1.
        assert_eq!(stability.messages, 4);
        assert!(stability.prefix_ratio < 1.0);
    }

    #[test]
    fn cache_breakpoints_mark_static_end_and_volatile_tail() {
        let mut projection = Projection::new(StaticPrefix::new(
            &[json!({"name": "read"})],
            "sys",
            "obj",
            600,
        ));
        projection.push_history(msg("u1"));
        projection.push_history(msg("a1"));
        projection
            .tail_mut()
            .set(TailSlot::Keystone, "<work-state>\nx\n</work-state>");
        let breakpoints = cache_breakpoints(&projection);
        assert_eq!(breakpoints.static_prefix_end, 3);
        assert_eq!(breakpoints.volatile_tail_start, 5);
        let view = projection.messages();
        assert_eq!(view.len(), 6);
        assert!(view[breakpoints.volatile_tail_start]
            .text
            .starts_with("<work-state>"));
        // Without a tail the boundary sits at the end of the view.
        let mut bare = Projection::new(StaticPrefix::new(&[], "sys", "obj", 600));
        bare.push_history(msg("u1"));
        let bare_breakpoints = cache_breakpoints(&bare);
        assert_eq!(bare_breakpoints.volatile_tail_start, 4);
        assert_eq!(bare_breakpoints.volatile_tail_start, bare.messages().len());
    }

    #[test]
    fn clear_at_least_prices_suffix_rewrite_at_1_25x() {
        let exact = clear_at_least(1000, 800);
        assert_eq!(exact.rewrite_cost_tokens, 1000.0);
        assert_eq!(exact.net_saving_tokens, 0.0);
        assert!(!exact.worthwhile, "cleared tokens must strictly outweigh");
        let over = clear_at_least(1001, 800);
        assert!(over.worthwhile);
        assert_eq!(over.net_saving_tokens, 1.0);
        assert_eq!(min_clear_tokens(800), 1001);
        assert_eq!(min_clear_tokens(0), 1);
        assert_eq!(min_clear_tokens(3), 4);
        let nothing = clear_at_least(0, 100);
        assert!(!nothing.worthwhile);
        assert_eq!(nothing.rewrite_cost_tokens, 125.0);
    }

    #[test]
    fn anchor_version_validation_detects_body_tampering() {
        let (block, _) = render_anchor("objective: stable", 600);
        assert!(anchor_version_is_valid(&block));
        assert!(!anchor_version_is_valid(
            &block.replace("stable", "changed")
        ));
        assert!(!anchor_version_is_valid(
            "<work-anchor version=\"000000000000\">\nobjective: stable\n</work-anchor>"
        ));
        assert!(!anchor_version_is_valid("not an anchor"));
        assert!(!anchor_version_is_valid(
            "<work-anchor version=\"short\">\nx\n</work-anchor>"
        ));
    }
}

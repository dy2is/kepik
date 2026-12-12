//! S10 — the WP3 mission packet: pure renderer + memo slot + source/seat
//! helpers (mission spec `mission-packet.md` §2.1/§2.3/§2.4's pure half).
//!
//! Python `ContextManager._with_mission_packet` (`kern/context.py:1500-1753`)
//! renders ONE `user`-role `<mission-context>` message before the latest user
//! ask, composed of at most three parts in this order: `### KERN.md` (body
//! stripped + capped at 2000 code points, skipped when the view already carries
//! `<project-instructions source="KERN.md">`), `### env facts` (BM25 top-3 over
//! `topic='env'` notes), and `### codegraph` (`### find` blocks cap 2, each
//! 400 code points; `### <path>` outlines cap 3, each 40 lines + `... (N
//! more)`). The inner block is capped at `mission_packet_cap(A)` code points.
//!
//! Purity (C3/C5/C13/C14): this module performs NO fs/env/sqlite/clock reads
//! and spawns nothing. Every impure feed is INJECTED by the caller:
//! `MissionSources.kern_md` (boundary read, `errors='replace'`), `env_facts`
//! (read-only `ProjectionMemoryReader::find_notes(Some("env"), None, 50, &[],
//! None)` rows, created DESC — SELECT only, never bumped — DI-MP-2/DI-MP-9),
//! the READ-ONLY `&dyn MissionIndex` snapshot (the real codegraph index and
//! its writes are F6+; S10 consumes injected snapshots only — DI-MP-3/
//! DI-MP-12), and `MissionEnvOptions.now/power_law/decay_beta` (Python reads
//! `time.time()` / `KEPIK_DECAY_POWER` / `KEPIK_DECAY_BETA` inside the ranking;
//! the caller resolves them at the boundary — DI-MP-4). `repo_ctx_present` is
//! caller-resolved (DI-MP-8): the Rust repo-context injector is not ported
//! (F6), so an unwired caller passes `false` and the packet carries KERN.md.
//!
//! Intentional differences pinned by `fixtures/context-memory/
//! mission_packet_v1/` (DI-MP-1..13, mission-packet.md §7.2):
//! * DI-MP-1: the codegraph targeting text is the SOURCE USER EVENT's text
//!   when `src_n` names a user event (Python always uses `latest_user_text`,
//!   so a cold `continue` turn builds the packet from "continue" and loses
//!   the ask — fixture `S1` pins both blocks). `MissionExtractionKind`
//!   records which text extraction produced: `SourceUser` (source event text
//!   when a newer continuation exists), `LatestUser` (source == latest user),
//!   `Objective` (objective fallback: Python parity, extraction =
//!   `latest_user_text`). The env query keeps Python's raw rescan semantics:
//!   it ranks against `latest_user_text` (the last user event, continuation
//!   or not). If a last user event's text is whitespace-only, Python's
//!   rescan would use an EARLIER non-empty user text — the injected seam has
//!   no events here, so S10 ranks against the (empty) latest text and renders
//!   no env section; the 30-case corpus never exercises this corner and the
//!   F6 boundary owns the rescan fix if one is ever measured (DI-MP-1
//!   blast-radius note; not silently hidden).
//! * DI-MP-6: the memo is an insertion-ordered vector with Python's exact
//!   LRU policy (max 9 entries; when `len > 8`, drop the FIRST FOUR in
//!   insertion order BEFORE the lookup; hits never reorder).
//! * DI-MP-5: the key ads `sid` (Python's dict lives on `session._runtime`);
//!   `available` is deliberately NOT part of the key (fixture `R8`).
//!
//! Fail-open (Python's outer catch): `render_mission_packet` is infallible.
//! Per-call `MissionIndex` errors increment `index_errors` and skip that
//! block. The envelope error channel `MissionRender.env_error` exists for the
//! Python `debunglog.swallowed(sess, 'mission_packet.env_facts', exc)` mirror;
//! in the injected-facts design the env pipeline has no read to fail, so the
//! pure renderer never sets it (the F6 boundary owns the read and its
//! telemetry) — the store-down shape reaches S10 as injected empty facts
//! (fixture `R12b`: KERN.md + codegraph survive, no env section). The
//! strict-memory note PROPOSAL is gated by the ASSEMBLER on
//! `AssemblySettings.strict_memory`; this module never reads the flag.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::sync::OnceLock;

use serde_json::Value;

use crate::context_budget::mission_packet_cap;
use crate::memory::context_assembly::{is_anchor_message, is_work_state_message};
use crate::memory::pager::PagerMessage;
use crate::memory::recall::{Bm25Index, RecallDoc, RecallOptions};

// ---- injected, READ-ONLY structural index ---------------------------------

/// Python `CodeGraph` read surface, injected as a snapshot (the real index is
/// F6+; see mission-packet.md §3.3). ALL methods are `&self` and READ-ONLY —
/// no method can mutate a store (C14).
pub trait MissionIndex {
    /// Python `CodeGraph.module_paths()`: module nodes ORDER BY path LIMIT 400.
    fn module_paths(&self) -> io::Result<Vec<String>>;
    /// Python `(root / p).exists()`: resolved from the index's file inventory,
    /// never the live filesystem (DI-MP-12).
    fn path_exists(&self, path: &str) -> bool;
    /// Python `CodeGraph.find(name)` text (raw; the renderer applies
    /// `out[:400]` code points).
    fn find(&self, name: &str) -> io::Result<String>;
    /// Python `CodeGraph.outline(path)` text (raw; the renderer applies the
    /// 40-line cap).
    fn outline(&self, path: &str) -> io::Result<String>;
}

/// Fixture/probe snapshot. Unknown find/outline key => Err (fail-open, and the
/// parity test asserts zero misses so fixture drift fails loudly).
#[derive(Debug, Clone, Default)]
pub struct MissionSnapshot {
    pub module_paths: Vec<String>,
    pub existing_paths: BTreeSet<String>,
    pub find: BTreeMap<String, String>,
    pub outline: BTreeMap<String, String>,
}

impl MissionIndex for MissionSnapshot {
    fn module_paths(&self) -> io::Result<Vec<String>> {
        Ok(self.module_paths.clone())
    }

    fn path_exists(&self, path: &str) -> bool {
        self.existing_paths.contains(path)
    }

    fn find(&self, name: &str) -> io::Result<String> {
        self.find.get(name).cloned().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("mission snapshot: no `find` answer recorded for {name}"),
            )
        })
    }

    fn outline(&self, path: &str) -> io::Result<String> {
        self.outline.get(path).cloned().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("mission snapshot: no `outline` answer recorded for {path}"),
            )
        })
    }
}

// ---- injected impure inputs -----------------------------------------------

/// One env row: `ProjectionMemoryReader::find_notes` `text` + `created`
/// (read-only SELECT; the caller owns the read — DI-MP-9).
#[derive(Debug, Clone, PartialEq)]
pub struct MissionEnvFact {
    pub text: String,
    pub created: f64,
}

/// The ranking clock and decay knobs, resolved at the BOUNDARY (Python reads
/// `time.time()` / `KEPIK_DECAY_POWER` / `KEPIK_DECAY_BETA` inside
/// `BM25Index.search`; the pure layer never does — DI-MP-4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MissionEnvOptions {
    /// Python `time.time()` in `BM25Index.search`.
    pub now: f64,
    /// `KEPIK_DECAY_POWER` truthiness (oracle default false).
    pub power_law: bool,
    /// `KEPIK_DECAY_BETA` (oracle default 0.5).
    pub decay_beta: f64,
}

impl Default for MissionEnvOptions {
    fn default() -> Self {
        Self {
            now: 0.0,
            power_law: false,
            decay_beta: 0.5,
        }
    }
}

/// Per-turn inputs. The router/caller owns every impure read (F6 boundary;
/// S10 probe/tests inject snapshots).
pub struct MissionSources<'a> {
    /// F6: does the system prompt already carry KERN.md (the
    /// `<project-instructions source="KERN.md">` marker)? Caller-resolved on
    /// every assembly — Python can flip it mid-turn (mission-packet.md §1.5),
    /// so the assembler must NOT assume it is turn-constant.
    pub repo_ctx_present: bool,
    /// Boundary read of `<root>/KERN.md` (errors='replace'), RAW — the
    /// renderer applies `.strip()` + the 2000-code-point cap (DI-MP-10).
    pub kern_md: Option<&'a str>,
    /// `find_notes(topic="env", limit=50)` rows, created DESC (read-only).
    /// Empty after a failed store read (R12b shape: no env section).
    pub env_facts: &'a [MissionEnvFact],
    /// The structural index snapshot. `None` = unavailable (R12a shape): the
    /// codegraph sections are absent with the announced gap; KERN.md + env
    /// facts still render. The real index is F6+ (DI-MP-3).
    pub index: Option<&'a dyn MissionIndex>,
    pub env: MissionEnvOptions,
}

// ---- source / seat helpers ------------------------------------------------

/// Where the codegraph targeting text came from (DI-MP-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissionExtractionKind {
    /// The source user event's text (a continuation event followed the ask:
    /// extraction != latest user text).
    SourceUser,
    /// The source user event IS the last user event (extraction == latest
    /// user text; Python parity text).
    LatestUser,
    /// The objective fallback (`src_n` from an objective event; extraction =
    /// `latest_user_text`, Python parity — the objective has no user text).
    Objective,
}

impl MissionExtractionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MissionExtractionKind::SourceUser => "source-user",
            MissionExtractionKind::LatestUser => "latest-user",
            MissionExtractionKind::Objective => "objective",
        }
    }
}

/// The per-turn source key + extraction texts (pure: reads only the event
/// slice). Mirrors Python `context.py:1516-1567`.
#[derive(Debug, Clone, PartialEq)]
pub struct MissionSource {
    /// Python `src_n`; `None` = no packet (S3 shape).
    pub n: Option<u64>,
    /// The last user event's text, no continuation filter (always extracted,
    /// even on a memo hit — it drives insertion).
    pub latest_user_text: String,
    /// The codegraph targeting text (DI-MP-1).
    pub extraction_text: String,
    pub extraction_kind: MissionExtractionKind,
}

/// Python `engine._CONTINUATION_WORDS` + `_is_continuation_prompt`
/// (`engine/core.py:362-392`), called with the default
/// `has_active_objective=True` exactly like `_with_mission_packet` does (a
/// terse word is skipped even when no objective exists).
const CONTINUATION_WORDS: &[&str] = &[
    "continue",
    "cotntinue",
    "cont",
    "c",
    "go",
    "go on",
    "keep going",
    "proceed",
    "next",
    "next step",
    "ok",
    "yes",
    "oui",
    "continuer",
    "vas-y",
    "y",
    "k",
];

/// Python `_is_continuation_prompt(text, has_active_objective)`: a
/// continuation exists only with an active objective; the predicate strips,
/// lowercases and rstrips `"!., "` before the set lookup.
pub fn is_continuation_prompt(text: &str, has_active_objective: bool) -> bool {
    if !has_active_objective {
        return false;
    }
    let normalized = text
        .trim()
        .to_lowercase()
        .trim_end_matches(['!', '.', ',', ' '])
        .to_string();
    CONTINUATION_WORDS.contains(&normalized.as_str())
}

/// Python `context.py:1513-1545` source-key extraction + `:1563-1567`
/// always-extracted latest user text. A non-continuation user event WITHOUT an
/// `n` falls through to the objective scan exactly like Python
/// (`ev.get('n', src_n)` keeps the previous `None`).
pub fn mission_source(events: &[Value]) -> MissionSource {
    fn kind_of(ev: &Value) -> &str {
        ev.get("kind").and_then(Value::as_str).unwrap_or("")
    }
    fn text_of(ev: &Value) -> &str {
        ev.get("text").and_then(Value::as_str).unwrap_or("")
    }
    // Always extracted (Python :1563-1567): the last `kind == "user"` text,
    // NO continuation filter.
    let latest_user_text = events
        .iter()
        .rev()
        .find(|ev| kind_of(ev) == "user")
        .map(text_of)
        .unwrap_or("")
        .to_string();
    // Source key (Python :1520-1537): the LAST non-continuation user event.
    for ev in events.iter().rev() {
        if kind_of(ev) != "user" {
            continue;
        }
        let text = text_of(ev);
        if is_continuation_prompt(text, true) {
            continue;
        }
        if let Some(n) = ev.get("n").and_then(Value::as_u64) {
            let extraction_text = text.to_string();
            let extraction_kind = if extraction_text == latest_user_text {
                MissionExtractionKind::LatestUser
            } else {
                MissionExtractionKind::SourceUser
            };
            return MissionSource {
                n: Some(n),
                latest_user_text: latest_user_text.clone(),
                extraction_text,
                extraction_kind,
            };
        }
        // No `n`: Python keeps `src_n = None` and falls to the objective scan.
        break;
    }
    // Objective fallback (Python :1530-1537): `ev.get('n', 0)`.
    for ev in events.iter().rev() {
        if kind_of(ev) == "objective" {
            return MissionSource {
                n: Some(ev.get("n").and_then(Value::as_u64).unwrap_or(0)),
                latest_user_text: latest_user_text.clone(),
                extraction_text: latest_user_text.clone(),
                extraction_kind: MissionExtractionKind::Objective,
            };
        }
    }
    // No source at all (S3): no packet, no memo entry.
    MissionSource {
        n: None,
        latest_user_text: latest_user_text.clone(),
        extraction_text: latest_user_text,
        extraction_kind: MissionExtractionKind::LatestUser,
    }
}

/// Python insertion (`context.py:1709-1751`) over the materialized history
/// (pins + dialogue; the Rust anchor/system prefix is NOT history — DI-MP-7).
/// `None` = unchanged view (the empty-view guard). Reverse-scan takes the LAST
/// exact user match; the fallback inserts before the FIRST user message (the
/// anchor/work-state predicates are kept for safety — Python skips them,
/// `context.py:1730-1749`), or after the leading system message when no user
/// message exists; never at the F08 pre-final-message seat (T12).
pub fn mission_insert_pos(history: &[PagerMessage], latest_user_text: &str) -> Option<usize> {
    if history.is_empty() {
        return None;
    }
    for index in (0..history.len()).rev() {
        if history[index].role == "user" && history[index].text == latest_user_text {
            return Some(index);
        }
    }
    match history.iter().position(|message| message.role == "user") {
        Some(pos) => {
            if is_work_state_message(&history[pos].text) || is_anchor_message(&history[pos].text) {
                Some(pos + 1)
            } else {
                Some(pos)
            }
        }
        None => {
            if history[0].role == "system" {
                Some(1)
            } else {
                Some(0)
            }
        }
    }
}

// ---- render ---------------------------------------------------------------

/// Serializable render telemetry; `text` is the wrapped block, empty = no
/// packet (no memo entry either).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MissionRender {
    /// Wrapped `<mission-context>…</mission-context>` block; empty = no parts.
    pub text: String,
    /// Block length in CODE POINTS (Python `len(block)`).
    pub chars: usize,
    /// `len(block)` in UTF-8 bytes (differs from `chars` only on non-ASCII).
    pub utf8_bytes: usize,
    /// The capped inner length in code points (wrapper excluded).
    pub inner_chars: usize,
    pub truncated: bool,
    /// Structural section names whose complete header survives in the packet.
    /// Source text that happens to contain a heading is not packet structure.
    pub sections: Vec<String>,
    /// Structural sections omitted or cut inside their header by the global cap.
    pub dropped_sections: Vec<String>,
    /// A source-specific limit (KERN.md, find, outline) trimmed content.
    pub source_truncated: bool,
    pub kern_md: bool,
    pub env_lines: usize,
    pub find_blocks: usize,
    pub outline_blocks: usize,
    pub source_n: Option<u64>,
    /// DI-MP-1 extraction kind ("source-user" | "latest-user" | "objective"),
    /// describing the text that built THIS render (a memo hit keeps the
    /// cached block's kind; only `latest_user_text` is refreshed — T31).
    pub extraction_kind: String,
    /// Seat input only; never rendered. Python re-extracts it on every call,
    /// including cache hits (`context.py:1563-1567`); Rust does the same
    /// (T31: a memo hit must move the seat with the FRESH latest user text).
    pub latest_user_text: String,
    pub extraction_text_chars: usize,
    pub index_available: bool,
    /// Per-query swallowed index errors (module_paths/find/outline; Python
    /// silently passes, DI-MP-11).
    pub index_errors: usize,
    /// The `debuglog.swallowed(sess,'mission_packet.env_facts',exc)` mirror.
    /// In the injected-facts design the env pipeline has no read to fail, so
    /// the pure renderer never sets it; the F6 boundary owns the read and its
    /// error telemetry (DI-MP-2/DI-MP-9).
    pub env_error: Option<String>,
    /// `[memory:mission_packet.env_facts] swallowed …` PROPOSAL (only when
    /// `env_error` is set); the assembler gates it on
    /// `AssemblySettings.strict_memory` — this module never reads the flag.
    pub strict_note: Option<String>,
}

#[derive(Clone, Copy)]
enum SectionKind {
    Instructions,
    Environment,
    Codegraph,
    Find,
    Outline,
}

#[derive(Default)]
struct MissionBody {
    text: String,
    headers: Vec<(SectionKind, String, usize)>,
    env_ends: Vec<usize>,
}

impl MissionBody {
    fn heading(&mut self, kind: SectionKind, name: String, separator: &str) {
        if !self.text.is_empty() {
            self.text.push_str(separator);
        }
        self.text.push_str("### ");
        self.text.push_str(&name);
        self.headers.push((kind, name, self.text.len()));
        self.text.push('\n');
    }

    fn finish(self, cap: usize, render: &mut MissionRender) {
        let inner = self.text.trim_end();
        let cut = inner.char_indices().nth(cap).map(|(offset, _)| offset);
        let kept = cut.unwrap_or(inner.len());
        for (kind, name, end) in self.headers {
            if end > kept {
                render.dropped_sections.push(name);
                continue;
            }
            match kind {
                SectionKind::Instructions => render.kern_md = true,
                SectionKind::Find => render.find_blocks += 1,
                SectionKind::Outline => render.outline_blocks += 1,
                SectionKind::Environment | SectionKind::Codegraph => {}
            }
            render.sections.push(name);
        }
        render.env_lines = self.env_ends.iter().take_while(|&&end| end <= kept).count();
        render.truncated = cut.is_some();
        let marker = if render.truncated {
            "\n...[truncated]"
        } else {
            ""
        };
        render.text = format!(
            "<mission-context>\n{}{marker}\n</mission-context>",
            &inner[..kept]
        );
        render.chars = render.text.chars().count();
        render.utf8_bytes = render.text.len();
        render.inner_chars = inner[..kept].chars().count() + marker.chars().count();
    }
}

fn capped_source(text: &str, cap: usize, render: &mut MissionRender) -> String {
    if let Some((offset, _)) = text.char_indices().nth(cap) {
        render.source_truncated = true;
        text[..offset].to_owned()
    } else {
        text.to_owned()
    }
}

/// Python `_PATH_RX` (`context.py:25`) — explicit paths from the turn text.
fn mission_path_regex() -> &'static regex::Regex {
    static RX: OnceLock<regex::Regex> = OnceLock::new();
    RX.get_or_init(|| {
        regex::Regex::new(
            r"(?:[\w.\-]+/)*[\w.\-]+\.(?:py|js|ts|tsx|jsx|rs|go|md|toml|json|ya?ml|css|html|sh|sql)",
        )
        .expect("mission path regex is a compile-time constant")
    })
}

/// Python `_WORD_RX` (`context.py:26`): bare words of >= 3 word chars.
fn mission_word_regex() -> &'static regex::Regex {
    static RX: OnceLock<regex::Regex> = OnceLock::new();
    RX.get_or_init(|| regex::Regex::new(r"\w{3,}").expect("mission word regex is constant"))
}

/// Mission-local env ranking constants (Python passes FIXED args at
/// `context.py:1680-1681`): `half_life_s=7*86400.0`, `recency_weight=0.1`.
/// Deliberately NOT read from `RecallSettings` (any future operator tuning of
/// recall decay must not move the mission packet's ranking).
pub const MISSION_ENV_HALF_LIFE_S: f64 = 7.0 * 86_400.0;
pub const MISSION_ENV_RECENCY_WEIGHT: f64 = 0.1;

/// Infallible by construction (Python's outer catch, `context.py:1752-1753`):
/// every per-call source read is wrapped; an index error increments
/// `index_errors` and skips that block only.
pub fn render_mission_packet(
    source: &MissionSource,
    sources: &MissionSources<'_>,
    available: u64,
) -> MissionRender {
    let mut render = MissionRender {
        source_n: source.n,
        latest_user_text: source.latest_user_text.clone(),
        extraction_kind: source.extraction_kind.as_str().to_string(),
        extraction_text_chars: source.extraction_text.chars().count(),
        index_available: sources.index.is_some(),
        ..MissionRender::default()
    };
    let Some(_) = source.n else {
        // Python `context.py:1539-1540`: no source key -> view unchanged.
        return render;
    };

    // (a) Explicit paths (Python :1580-1587): first 3 existing unique regex
    // matches of the extraction text. Existence is the INJECTED file
    // inventory, never the live FS (DI-MP-12); no index => no paths.
    let mut paths: Vec<String> = Vec::new();
    for matched in mission_path_regex().find_iter(&source.extraction_text) {
        let path = matched.as_str().to_string();
        let exists = sources.index.is_some_and(|index| index.path_exists(&path));
        if !exists {
            continue;
        }
        if !paths.contains(&path) {
            paths.push(path);
            if paths.len() >= 3 {
                break;
            }
        }
    }

    // (b) Module stems (Python :1596-1603): `k.lower().split('/')[-1]`,
    // then before the LAST dot. A module_paths error degrades to no stems
    // (Python swallows; the per-call error is counted, DI-MP-11).
    let mut stems: HashSet<String> = HashSet::new();
    if let Some(index) = sources.index {
        match index.module_paths() {
            Ok(module_paths) => {
                for module in module_paths {
                    let lower = module.to_lowercase();
                    let base = lower.rsplit('/').next().unwrap_or("");
                    let stem = base
                        .rsplit_once('.')
                        .map(|(stem, _)| stem)
                        .unwrap_or(base)
                        .to_string();
                    stems.insert(stem);
                }
            }
            Err(_) => render.index_errors += 1,
        }
    }

    // Wanted stems (Python :1604-1611): first 30 word tokens, dedupe in token
    // order, cap 3.
    let mut wanted: Vec<String> = Vec::new();
    for matched in mission_word_regex()
        .find_iter(&source.extraction_text)
        .take(30)
    {
        let word = matched.as_str().to_lowercase();
        if stems.contains(&word) && !wanted.contains(&word) {
            wanted.push(word);
            if wanted.len() >= 3 {
                break;
            }
        }
    }

    // (c) Exact-symbol find blocks (Python :1612-1624), cap 2 appended.
    // A negative result ("no symbol named …") does NOT start with "error" and
    // is appended and counts toward the cap.
    let mut blocks = Vec::new();
    if let Some(index) = sources.index {
        for word in &wanted {
            if blocks.len() >= 2 {
                break;
            }
            let out = match index.find(word) {
                Ok(out) => out,
                Err(_) => {
                    render.index_errors += 1;
                    String::new()
                }
            };
            if !out.trim().is_empty() && !out.trim().starts_with("error") {
                // CODE POINTS, exactly `out[:400]` (T4/T30 kill byte slices).
                let body = capped_source(&out, 400, &mut render);
                blocks.push((SectionKind::Find, format!("find {word}"), body));
            }
        }
    }

    // (d) Outlines for the explicit paths (Python :1625-1636), 40 lines each
    // + `... (N more)`. `lines()` matches Python `splitlines()` here because
    // CodeGraph outline text is `\n`-joined (port table note: do NOT reuse
    // for arbitrary file text).
    if let Some(index) = sources.index {
        for path in &paths {
            let out = match index.outline(path) {
                Ok(out) => out,
                Err(_) => {
                    render.index_errors += 1;
                    String::new()
                }
            };
            if out.is_empty() {
                continue;
            }
            let lines: Vec<&str> = out.lines().collect();
            let mut shown: Vec<String> = Vec::new();
            if lines.len() > 40 {
                render.source_truncated = true;
                shown.extend(lines[..40].iter().map(|line| (*line).to_string()));
                shown.push(format!("... ({} more)", lines.len() - 40));
            } else {
                shown = lines.iter().map(|line| (*line).to_string()).collect();
            }
            blocks.push((SectionKind::Outline, path.clone(), shown.join("\n")));
        }
    }

    // (e) KERN.md (Python :1637-1651, :1689-1694): stripped THEN capped at
    // 2000 code points; skipped when the view already carries the marker.
    let mut packet = MissionBody::default();
    if let Some(kern) = sources.kern_md {
        let body = kern.trim();
        if !body.is_empty() && !sources.repo_ctx_present {
            packet.heading(SectionKind::Instructions, "KERN.md".into(), "\n\n");
            packet
                .text
                .push_str(&capped_source(body, 2000, &mut render));
        }
    }

    // (f) env facts (Python :1652-1688): BM25 top-3 against the turn's own
    // text, 7-day half-life, 0.1 recency weight — mission-local constants,
    // never `RecallSettings`. Zero-overlap docs are dropped by the ranker
    // (base <= 0) exactly like Python. The query is the LAST user event text
    // (continuation or not); a whitespace-only latest text renders no env
    // section in the injected seam (module-doc DI-MP-1 note).
    let query = source.latest_user_text.as_str();
    if !query.trim().is_empty() && !sources.env_facts.is_empty() {
        let docs: Vec<RecallDoc> = sources
            .env_facts
            .iter()
            .enumerate()
            .map(|(index, fact)| RecallDoc {
                id: index.to_string(),
                text: fact.text.clone(),
                tokens: Vec::new(),
                pinned: false,
                ts: fact.created,
                source: "env".to_string(),
                importance: 1,
                access_count: 0,
                kind: String::new(),
                half_life_s: None,
            })
            .collect();
        let mut index = Bm25Index::default();
        index.build(docs);
        let hits = index.search(
            query,
            RecallOptions {
                now: sources.env.now,
                half_life_s: Some(MISSION_ENV_HALF_LIFE_S),
                recency_weight: MISSION_ENV_RECENCY_WEIGHT,
                power_law: sources.env.power_law,
                decay_beta: sources.env.decay_beta,
                ..RecallOptions::default()
            },
        );
        let mut env_lines: Vec<String> = Vec::new();
        for hit in hits.into_iter().take(3) {
            let text = hit
                .id
                .parse::<usize>()
                .ok()
                .and_then(|id| sources.env_facts.get(id))
                .map(|fact| fact.text.trim().to_string())
                .unwrap_or_default();
            if !text.is_empty() {
                env_lines.push(text);
            }
        }
        if !env_lines.is_empty() {
            packet.heading(SectionKind::Environment, "env facts".into(), "\n\n");
            for (index, fact) in env_lines.iter().enumerate() {
                if index != 0 {
                    packet.text.push('\n');
                }
                packet.text.push_str("- ");
                packet.text.push_str(fact);
                packet.env_ends.push(packet.text.len());
            }
        }
    }

    if !blocks.is_empty() {
        packet.heading(SectionKind::Codegraph, "codegraph".into(), "\n\n");
        for (index, (kind, name, body)) in blocks.into_iter().enumerate() {
            packet.heading(kind, name, if index == 0 { "" } else { "\n\n" });
            packet.text.push_str(&body);
        }
    }
    if !packet.text.is_empty() {
        packet.finish(mission_packet_cap(available), &mut render);
    }
    render
}

// ---- memo slot (Python `_mission_packet_lru`, `context.py:1552-1560`) ------

/// One memo entry key: Python `('mission_packet', src_n, repo_ctx_present)`
/// plus the Rust `sid` (Python's dict is implicitly session-scoped on
/// `session._runtime`; a long-lived assembler must not hand one session's
/// block to another — DI-MP-5). `available` is deliberately NOT in the key
/// (fixture `R8`: A=30000 block reused at A=1024).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissionKey {
    pub sid: String,
    pub src_n: u64,
    pub repo_ctx_present: bool,
}

/// Insertion-ordered memo with Python's exact F-46 LRU policy (DI-MP-6):
/// when `len > 8`, drop the FIRST FOUR entries in insertion order BEFORE the
/// lookup; a hit never reorders. The full `MissionRender` is stored (not just
/// the block) so memo-hit telemetry (source_n, extraction kind,
/// index_available, env_error) stays truthful; a hit refreshes ONLY
/// `latest_user_text` from the fresh source (T31), keeping the cached block.
#[derive(Debug, Default)]
pub struct MissionSlot {
    entries: Vec<(MissionKey, MissionRender)>,
}

impl MissionSlot {
    /// Python: the dict may hold at most 9 entries before an eviction (the
    /// eviction fires when `len > 8`, dropping the first four).
    pub const MAX_ENTRIES: usize = 9;

    /// Python parity + sid (mission-packet.md §2.3). `memo_hit=true` when the
    /// cached block was reused; a hit does NOT call any `MissionIndex` method
    /// or re-render. No negative memo: an empty render does NOT insert (a
    /// later call with the newly-present sources renders — T10).
    pub fn render(
        &mut self,
        events: &[Value],
        sid: &str,
        sources: Option<&MissionSources<'_>>,
        available: u64,
    ) -> (MissionRender, bool) {
        let source = mission_source(events);
        let Some(sources) = sources else {
            // Python returns before touching the cache (`context.py:1510-1515`).
            return (
                MissionRender {
                    source_n: source.n,
                    latest_user_text: source.latest_user_text,
                    extraction_kind: source.extraction_kind.as_str().to_string(),
                    extraction_text_chars: source.extraction_text.chars().count(),
                    ..MissionRender::default()
                },
                false,
            );
        };
        let Some(src_n) = source.n else {
            // Python returns before touching the cache (`context.py:1539-1540`).
            return (
                MissionRender {
                    source_n: None,
                    latest_user_text: source.latest_user_text,
                    extraction_kind: source.extraction_kind.as_str().to_string(),
                    extraction_text_chars: source.extraction_text.chars().count(),
                    index_available: sources.index.is_some(),
                    ..MissionRender::default()
                },
                false,
            );
        };
        // Evict BEFORE the lookup (Python :1555-1560), only when a render
        // can proceed.
        if self.entries.len() > 8 {
            self.entries.drain(..4);
        }
        let key = MissionKey {
            sid: sid.to_string(),
            src_n,
            repo_ctx_present: sources.repo_ctx_present,
        };
        if let Some((_, cached)) = self.entries.iter().find(|(entry, _)| *entry == key) {
            // Hit: reuse the cached block/telemetry; refresh ONLY the seat
            // input (Python recomputes latest_user_text on every call — a
            // mid-turn continuation changes it while src_n stays the same).
            let mut render = cached.clone();
            render.latest_user_text = source.latest_user_text.clone();
            return (render, true);
        }
        let render = render_mission_packet(&source, sources, available);
        if render.text.is_empty() {
            // Python's no-negative-memo (`context.py:1701-1702`).
            return (render, false);
        }
        self.entries.push((key, render.clone()));
        (render, false)
    }

    /// Drop every memo entry. Python's mission cache is independent of the
    /// two recall memos and dies only with the session runtime; S10 exposes
    /// an explicit invalidator for history-rewriting callers (NOT coupled to
    /// `invalidate_recall` — mission-packet.md §2.3).
    pub fn invalidate(&mut self) {
        self.entries.clear();
    }

    /// Probe/tests only: the current keys in insertion order.
    pub fn keys(&self) -> Vec<MissionKey> {
        self.entries.iter().map(|(key, _)| key.clone()).collect()
    }

    /// Probe/tests only: insertion-ordered key count.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
#[path = "mission_packet_tests.rs"]
mod mission_packet_tests;

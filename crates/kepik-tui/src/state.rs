use crate::models::ModelPicker;
use crate::theme::Theme;
use crossterm::style::Color;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone)]
pub struct Turn {
    pub text: String,
    pub is_user: bool,
}

/// Clickable disclosure target painted on a transcript row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityClickTarget {
    /// Toggle a single routine-success activity card by its ledger entry ID.
    Card(String),
    /// Toggle a quiet tool group by its canonical key (`group:<first_entry_id>`).
    Group(String),
}

/// Mirror the daemon's complete plan bounds so the counter covers every step.
pub const TODO_MAX_ITEMS: usize = 32;
pub const TODO_TEXT_MAX: usize = 240;
pub const WORKING_NOTES_MAX: usize = 24;
pub const WORKING_NOTE_TEXT_MAX: usize = 320;
pub const TODO_ID_MAX: usize = 128;
pub const TODO_STATUS_MAX: usize = 64;
pub const REVIEW_VERDICT_MAX: usize = 64;
pub const REVIEW_REASON_MAX: usize = 512;
pub const REVIEW_NEXT_STEP_MAX: usize = 256;
pub const REVIEW_ERROR_MAX: usize = 512;
/// Maximum length of a daemon-reported error retained for the focus surface.
pub const LATEST_ERROR_MAX: usize = 512;
/// Maximum length of a daemon-reported terminal stop reason in the TUI projection.
pub const STOP_REASON_MAX: usize = 160;
/// Maximum display length for a daemon-owned tool receipt identifier.
/// Receipt IDs are projection metadata only and never establish event identity.
pub const RECEIPT_ID_MAX: usize = 128;

/// Maximum display length for a daemon-owned tool diff projection. Diffs are
/// opaque daemon text and are bounded before they can grow the TUI ledger.
pub const DIFF_TEXT_MAX: usize = 512;

/// Bounded projection limits for Sub-Agents vNext swarm state. These are
/// presentation ceilings so malformed or oversized streams cannot grow TUI
/// memory without bound.
pub const SWARM_MAX_AGENTS: usize = 32;
pub const SWARM_MAX_LEASES: usize = 32;
pub const SWARM_MAX_STEERS_PER_AGENT: usize = 8;
pub const SWARM_TEXT_MAX: usize = 200;
pub const SWARM_HANDLE_MAX: usize = 96;
pub const SWARM_PATH_MAX: usize = 256;
pub const SWARM_STATUS_MAX: usize = 48;
pub const SWARM_MODEL_MAX: usize = 96;
pub const SWARM_ANSWER_MAX: usize = 320;
pub const SWARM_MAX_OPEN_QUESTIONS: usize = 4;

/// Bounded projection limits for DeepThink vNext reasoning state. These are
/// presentation ceilings so malformed or oversized streams cannot grow TUI
/// memory without bound.
pub const DT_MAX_PROVENANCE: usize = 32;
pub const DT_MAX_SCRATCH_REFS: usize = 16;
pub const DT_MAX_NULLSPACE: usize = 16;
pub const DT_MAX_CANDIDATES: usize = 24;
pub const DT_MAX_PROBES: usize = 32;
pub const DT_MAX_CRITIQUES: usize = 16;
pub const DT_TEXT_MAX: usize = 240;
pub const DT_ID_MAX: usize = 96;
pub const DT_PATH_MAX: usize = 256;
pub const DT_POINTER_MAX: usize = 192;
pub const DT_TAG_MAX: usize = 64;

/// There is no persistent top header; the transcript begins at row 0 and the
/// single notice/error/toast band is docked directly above the composer.
pub(crate) const HEADER_ROWS: usize = 0;
pub(crate) const NOTICE_ROWS: usize = 1;
pub(crate) const STATUS_ROWS: usize = 1;
pub(crate) const DOCK_PANEL_ROWS: usize = 4;
const DOCK_EDGE_MIN_HEIGHT: usize = 24;
/// Left ledger gutter columns (marker, rail, gap). The right side mirrors it
/// with the scrollbar and margin, so text measures `width - 2 * gutter`.
/// User lanes are rail-first: their marker slot is empty and the rail glyph
/// is painted at column 0, with the two gap cells after the rail.
pub(crate) const LEDGER_GUTTER: usize = 3;
pub(crate) const FIELD_TOP: usize = HEADER_ROWS;

/// Reserve the panel and, where there is room, a row for its bottom edge.
pub(crate) fn dock_rows_for_height(rows: usize) -> usize {
    DOCK_PANEL_ROWS + usize::from(rows >= DOCK_EDGE_MIN_HEIGHT)
}

/// Top row of the composer dock, anchored above the bottom status lane.
pub(crate) fn dock_y_for_height(rows: usize) -> usize {
    rows.saturating_sub(dock_rows_for_height(rows) + STATUS_ROWS)
}

/// The single notice/error/toast band row, docked directly above the composer.
pub(crate) fn notice_row_for_height(rows: usize) -> usize {
    dock_y_for_height(rows).saturating_sub(NOTICE_ROWS)
}

/// Exclusive bottom of the transcript field, for both projected and live frame heights.
/// Stops cleanly above the composer-docked notice band.
pub(crate) fn field_end_for_height(rows: usize) -> usize {
    notice_row_for_height(rows)
}

pub(crate) fn field_height(rows: usize) -> usize {
    field_end_for_height(rows).saturating_sub(FIELD_TOP)
}

/// A compact overlay uses the last field row. In recovery mode the gate
/// still needs a keys-first line even when no transcript row fits.
pub(crate) fn fallback_row(rows: usize) -> Option<usize> {
    field_end_for_height(rows)
        .checked_sub(1)
        .or_else(|| rows.checked_sub(5))
}

/// Keep an overlay above the notice band, or signal that it cannot fit.
pub(crate) fn field_panel_top(rows: usize, height: usize, preferred: usize) -> Option<usize> {
    let last_top = field_end_for_height(rows).checked_sub(height)?;
    Some(preferred.clamp(FIELD_TOP, last_top))
}

/// The input box gets no wider than this.
pub(crate) const DOCK_MAX_WIDTH: usize = 112;

/// Horizontal bounds shared by the composer and its command palette.
pub(crate) fn dock_bounds(cols: usize) -> (usize, usize) {
    let gutter = if cols < 60 { 1 } else { 2 };
    let width = DOCK_MAX_WIDTH.min(cols.saturating_sub(2 * gutter));
    ((cols - width) / 2, width)
}
/// Maximum daemon tool-result text retained in the in-memory ledger. Full
/// output paging requires a daemon source-range contract; this preview never
/// claims that omitted bytes remain locally available.
pub const TOOL_OUTPUT_MAX: usize = 16 * 1024;

/// The daemon's latest completion-review snapshot. This is a passive wire
/// projection: the TUI never computes or interprets a verdict locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSnapshot {
    pub verdict: String,
    pub reason: String,
    pub next_step: String,
    pub review_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskItem {
    /// Python's legacy todo wire shape omits IDs; native/typed snapshots may
    /// provide one. `None` is retained rather than inventing an identity.
    pub id: Option<String>,
    pub text: String,
    pub status: String,
    pub done_when: Option<String>,
    /// The Python wire field is `verified`; this name keeps the projection
    /// useful to clients without pretending a receipt is locally verified.
    pub verification: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingNote {
    pub label: &'static str,
    pub text: String,
}

/// Bounded projection of a daemon-reported territory lease held by a sub-agent.
/// Active leases clear truthfully when a `subagent_lease_released`,
/// `subagent_report`, or `subagent_terminal` frame reports release/completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmLeaseView {
    pub handle: String,
    pub prefix: String,
    pub paths: Vec<String>,
    pub access_mode: kepik_types::TerritoryAccessMode,
    pub issued_seq: u64,
    pub active: bool,
    pub release_reason: Option<String>,
}

/// Bounded projection of a live seam-based steering command routed to a child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmSteerView {
    pub steering_id: String,
    pub action: kepik_types::SubagentSteerAction,
    pub seam: Option<kepik_types::SteeringSeam>,
    pub instruction: Option<String>,
    pub journal_seq: Option<u64>,
}

/// Bounded projection of a sub-agent's structured `SubagentReportEnvelope`.
/// Counts and badges reflect only daemon-reported fields; nothing is inferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmReportView {
    pub answer: String,
    pub confidence: kepik_types::ReportConfidence,
    pub confidence_note: Option<String>,
    pub verified_count: u32,
    pub unverified_count: u32,
    pub evidence_ref_count: usize,
    pub report_ok: bool,
    pub report_path: Option<String>,
    pub error: Option<String>,
    pub open_questions: Vec<String>,
}

/// Bounded projection of one Sub-Agents vNext child in the swarm tree.
/// Depth is bounded by `kepik_types::MAX_SWARM_DEPTH` (2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwarmAgentView {
    pub handle: String,
    /// The engine gives each child a first name. `None` for a vNext child.
    pub name: Option<String>,
    pub parent_handle: Option<String>,
    pub depth: u8,
    pub task: String,
    pub objective: Option<String>,
    pub deliverable: Option<String>,
    pub model: String,
    pub status: String,
    pub terminal: bool,
    pub terminal_reason: Option<String>,
    pub step_n: u32,
    pub step_cap: Option<u32>,
    pub tokens_used: u64,
    pub token_cap: Option<u64>,
    pub max_depth: Option<u8>,
    pub max_children: Option<u8>,
    /// The engine's resolved access mode for an engine-owned child (`ro`/`rw`).
    /// `None` for a daemon-recorded vNext child, whose access is stated by its
    /// territory leases instead.
    pub mode: Option<String>,
    /// The engine-owned child's own session id, so its journal can be inspected
    /// directly. `None` for a vNext child and whenever the frame did not state
    /// it.
    pub child_session_id: Option<String>,
    pub active_tool: Option<String>,
    pub message: Option<String>,
    pub blackboard_hits: Option<u64>,
    pub leases: Vec<SwarmLeaseView>,
    pub steers: Vec<SwarmSteerView>,
    pub report: Option<SwarmReportView>,
}

/// Aggregate Sub-Agents vNext swarm projection held on `ViewState`.
/// All counters are strictly measured/reported from daemon telemetry frames —
/// never estimated or fabricated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwarmView {
    pub agents: Vec<SwarmAgentView>,
    pub total_spawns: u64,
    pub total_steers: u64,
    pub total_reports: u64,
    /// Number of additional agents dropped beyond `SWARM_MAX_AGENTS`.
    pub omitted_agents: usize,
}

impl SwarmView {
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// The name to show for a handle. A handle can come back in a later turn,
    /// and its newest agent replaces the older one.
    pub(crate) fn agent_name<'a>(&'a self, handle: &'a str) -> &'a str {
        let agent = self.agents.iter().find(|agent| agent.handle == handle);
        agent
            .and_then(|agent| agent.name.as_deref())
            .unwrap_or(handle)
    }

    pub fn active_agent_count(&self) -> usize {
        self.agents.iter().filter(|agent| !agent.terminal).count()
    }

    pub fn active_lease_count(&self) -> usize {
        self.agents
            .iter()
            .flat_map(|agent| agent.leases.iter())
            .filter(|lease| lease.active)
            .count()
    }

    /// Sum of reported `tokens_used` across retained agents.
    pub fn reported_tokens_used(&self) -> u64 {
        self.agents
            .iter()
            .fold(0u64, |acc, agent| acc.saturating_add(agent.tokens_used))
    }

    /// Sum of reported `step_n` across retained agents.
    pub fn reported_steps_used(&self) -> u64 {
        self.agents.iter().fold(0u64, |acc, agent| {
            acc.saturating_add(u64::from(agent.step_n))
        })
    }

    /// Look up a projected agent by handle.
    pub fn agent(&self, handle: &str) -> Option<&SwarmAgentView> {
        self.agents.iter().find(|agent| agent.handle == handle)
    }

    /// Mutable lookup by handle.
    pub(crate) fn agent_mut(&mut self, handle: &str) -> Option<&mut SwarmAgentView> {
        self.agents.iter_mut().find(|agent| agent.handle == handle)
    }

    /// Clear every active lease owned by `handle` with the given reason.
    pub(crate) fn clear_active_leases(&mut self, handle: &str, reason: &str) {
        if let Some(agent) = self.agent_mut(handle) {
            for lease in &mut agent.leases {
                if lease.active {
                    lease.active = false;
                    lease.release_reason = Some(reason.to_owned());
                }
            }
        }
    }
}

/// DeepThink vNext adaptive compute depth regime (`D0`–`D3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepThinkDepth {
    D0,
    D1,
    D2,
    D3,
}

impl DeepThinkDepth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::D0 => "D0",
            Self::D1 => "D1",
            Self::D2 => "D2",
            Self::D3 => "D3",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "D0" | "0" | "NONE" | "DIRECT" => Some(Self::D0),
            "D1" | "1" | "LOW" | "LIGHT" | "S" => Some(Self::D1),
            "D2" | "2" | "MEDIUM" | "MED" | "M" => Some(Self::D2),
            "D3" | "3" | "HIGH" | "DEEP" | "MAX" | "L" | "XL" => Some(Self::D3),
            _ => None,
        }
    }
}

/// DeepThink vNext 5-phase deterministic pipeline state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepThinkPhase {
    Frame,
    Research,
    Imagine,
    Falsify,
    Synthesize,
}

impl DeepThinkPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "Frame",
            Self::Research => "Research",
            Self::Imagine => "Imagine",
            Self::Falsify => "Falsify",
            Self::Synthesize => "Synthesize",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "frame" | "open" | "triage" | "route" => Some(Self::Frame),
            "research" | "verify" | "gather" | "explore" => Some(Self::Research),
            "imagine" | "diverge" | "deep_divergence" | "hypothesize" | "diversify" => {
                Some(Self::Imagine)
            }
            "falsify" | "adjudicate" | "probe" | "critique" | "craf" => Some(Self::Falsify),
            "synthesize" | "revise" | "score" | "close" => Some(Self::Synthesize),
            _ => None,
        }
    }
}

/// Explicit adjudication verdict for a DeepThink falsification probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepThinkProbeVerdict {
    Pass,
    Falsified,
    InDoubt,
}

impl DeepThinkProbeVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Falsified => "FALSIFIED",
            Self::InDoubt => "IN_DOUBT",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PASS" | "PASSED" | "VERIFIED" | "CONFIRMED" | "ACCEPTED" | "OK" | "SURVIVED" => {
                Self::Pass
            }
            "FALSIFIED" | "FAIL" | "FAILED" | "REFUTED" | "DEAD" | "KILLED" | "DISPROVED"
            | "REJECTED" => Self::Falsified,
            _ => Self::InDoubt,
        }
    }
}

/// Bounded projection of a DeepThink hypothesis candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepThinkCandidateView {
    pub cid: String,
    pub claim: String,
    pub status: String,
    pub falsifier: Option<String>,
    pub dead: bool,
    pub reason: Option<String>,
}

/// Bounded projection of an adjudicated DeepThink falsification probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepThinkProbeView {
    pub probe_id: String,
    pub cid: Option<String>,
    pub verdict: DeepThinkProbeVerdict,
    pub summary: String,
    pub provenance: Option<String>,
    /// Reported MinHash independent-source count (numerator).
    pub independent_sources: Option<u32>,
    /// Reported total source count (denominator).
    pub total_sources: Option<u32>,
}

/// Bounded projection of a DeepThink critique/disqualification note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepThinkCritiqueView {
    pub critique_id: String,
    pub target_cid: Option<String>,
    pub severity: Option<String>,
    pub note: String,
    pub kills_branch: bool,
}

/// Bounded projection of an isolated `SessionScratch` CAS snapshot reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepThinkScratchRef {
    pub path: String,
    pub digest: Option<String>,
    pub bytes: Option<u64>,
    pub note: Option<String>,
}

/// Bounded projection of an epistemic `<nullspace>` deliberated omission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepThinkNullspaceEntry {
    pub tag: String,
    pub branch: Option<String>,
    pub reason: String,
}

/// Bounded projection of a cryptographic provenance pointer (`[E:sha256:...]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepThinkProvenanceRef {
    pub pointer: String,
    pub source: Option<String>,
    pub verified: bool,
}

/// Reported DeepThink budget counters (measured/reported only, never invented).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeepThinkBudgetView {
    pub probes_used: u64,
    pub probes_allowed: Option<u64>,
    pub seconds_elapsed: Option<u64>,
    pub seconds_allowed: Option<u64>,
    pub tokens_used: Option<u64>,
    pub token_cap: Option<u64>,
    pub independent_sources: Option<u32>,
    pub total_sources: Option<u32>,
    pub quota_note: Option<String>,
}

/// Aggregate DeepThink vNext reasoning & sources projection held on `ViewState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeepThinkView {
    pub run_id: Option<String>,
    pub depth: Option<DeepThinkDepth>,
    pub phase: Option<DeepThinkPhase>,
    pub domain: Option<String>,
    pub effort: Option<String>,
    pub stakes: Option<String>,
    pub closed: bool,
    pub converged: Option<bool>,
    pub score_summary: Option<String>,
    pub survivors: Option<u64>,
    pub killed_by_probe: Option<u64>,
    pub budget: DeepThinkBudgetView,
    pub candidates: Vec<DeepThinkCandidateView>,
    pub probes: Vec<DeepThinkProbeView>,
    pub critiques: Vec<DeepThinkCritiqueView>,
    pub scratch_refs: Vec<DeepThinkScratchRef>,
    pub provenance: Vec<DeepThinkProvenanceRef>,
    pub nullspace: Vec<DeepThinkNullspaceEntry>,
    pub total_events: u64,
    pub omitted_items: usize,
}

impl DeepThinkView {
    pub fn is_empty(&self) -> bool {
        self.total_events == 0
            && self.run_id.is_none()
            && self.depth.is_none()
            && self.phase.is_none()
            && self.candidates.is_empty()
            && self.probes.is_empty()
            && self.scratch_refs.is_empty()
            && self.provenance.is_empty()
            && self.nullspace.is_empty()
    }

    pub fn dead_branch_count(&self) -> usize {
        self.candidates.iter().filter(|c| c.dead).count()
    }

    pub fn verified_provenance_count(&self) -> usize {
        self.provenance.iter().filter(|p| p.verified).count()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StyledSpan {
    pub text: String,
    pub fg: Color,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    /// Real underline (SGR 4) — links. A color-only link is not a link.
    pub underline: bool,
    /// Real strikethrough (SGR 9) — cancelled intents, closing D9. The
    /// glyph+word still carries the fact without the attribute.
    pub strike: bool,
}

#[derive(Clone, PartialEq)]
pub struct RenderLine {
    pub spans: Vec<StyledSpan>,
    pub is_user: bool,
    pub bg: Option<Color>,
}

/// The text of a timed tool card changes only at a whole second or a spinner
/// phase. A narrow card can omit both, in which case we remember the sample
/// but keep the static layout as the only source of rows.
struct TimedCardRows {
    sample: crate::reducer::ToolCardSample,
    rows: Option<Vec<RenderLine>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Speech {
        is_user: bool,
    },
    Activity {
        marker: char,
    },
    Gate,
    /// A durable journal compaction boundary. This is deliberately distinct
    /// from activity/gate rows so summary text can never be mistaken for a
    /// tool result or an operator decision.
    Compact {
        covers: Option<u64>,
        upto_n: Option<u64>,
    },
}

#[derive(Debug, Clone)]
pub struct LedgerEntry {
    pub id: String,
    /// Exact source content. Display status is derived separately and never
    /// overwrites this value.
    pub raw_text: String,
    /// The activity's intent headline (for example `exec cargo test`) kept
    /// when a result body replaces `raw_text`. Display metadata only.
    pub label: Option<String>,
    pub kind: EntryKind,
    pub status: Option<String>,
    /// Optional daemon-owned tool receipt metadata. This is never used as
    /// ledger/event identity and remains absent for legacy result frames.
    pub receipt_id: Option<String>,
    /// Optional daemon-owned tool diff projection. This is display metadata
    /// for the matching activity body and never becomes a new ledger row.
    pub diff: Option<String>,
    /// Counts of +/- line prefixes in the retained diff only, excluding
    /// +++/--- headers. These do not describe omitted text or parsed files.
    pub diff_additions: Option<usize>,
    pub diff_deletions: Option<usize>,
    /// Number of Unicode scalars omitted from a bounded tool-result preview.
    pub output_omitted_chars: Option<usize>,
}

impl LedgerEntry {
    pub(crate) fn is_thinking(&self) -> bool {
        matches!(self.kind, EntryKind::Activity { marker: '~' })
            && self.status.as_deref() == Some("thinking")
    }

    pub(crate) fn has_thinking_summary(&self) -> bool {
        self.is_thinking()
            && self.raw_text.chars().any(|ch| {
                !ch.is_whitespace()
                    && unicode_width::UnicodeWidthChar::width(ch).is_some_and(|width| width > 0)
            })
    }
}

fn diff_line_counts(diff: &str) -> (usize, usize) {
    diff.lines().fold((0, 0), |(additions, deletions), line| {
        (
            additions + usize::from(line.starts_with('+') && !line.starts_with("+++")),
            deletions + usize::from(line.starts_with('-') && !line.starts_with("---")),
        )
    })
}

/// Bound daemon tool output before it enters the retained ledger. The daemon
/// remains the source of full output; this client has no safe range cursor.
pub(crate) fn bounded_tool_output(text: &str) -> (String, Option<usize>) {
    let total = text.chars().count();
    if total <= TOOL_OUTPUT_MAX {
        return (text.to_owned(), None);
    }
    (
        text.chars().take(TOOL_OUTPUT_MAX).collect(),
        Some(total - TOOL_OUTPUT_MAX),
    )
}

/// Shared scrollbar dimensions used by both painting and mouse hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScrollbarGeometry {
    pub(crate) track_start: usize,
    pub(crate) track_height: usize,
    pub(crate) thumb_height: usize,
}

impl ScrollbarGeometry {
    #[cfg(test)]
    pub(crate) fn new(total_lines: usize, viewport_height: usize) -> Self {
        Self::with_track_start(total_lines, viewport_height, FIELD_TOP)
    }

    /// Geometry whose painted track begins at `track_start`. The renderer and
    /// the hit-testers must agree on the field's first painted row, so both
    /// pass the same layout constant rather than assuming a fixed origin.
    pub(crate) fn with_track_start(
        total_lines: usize,
        viewport_height: usize,
        track_start: usize,
    ) -> Self {
        let track_height = viewport_height;
        let thumb_height = if track_height == 0 || total_lines == 0 {
            0
        } else {
            (track_height
                .saturating_mul(viewport_height)
                .checked_div(total_lines)
                .unwrap_or(0)
                .max(1))
            .min(track_height)
        };
        Self {
            track_start,
            track_height,
            thumb_height,
        }
    }

    pub(crate) fn thumb_top(self, max_scroll: usize, offset: usize) -> usize {
        let available_track = self.track_height.saturating_sub(self.thumb_height);
        if available_track == 0 || max_scroll == 0 {
            return 0;
        }
        available_track.saturating_mul(offset.min(max_scroll)) / max_scroll
    }

    /// Return the position within the thumb where a pointer grabbed it.
    /// Coordinates outside the painted track (including its one-row origin)
    /// are not valid grab points, so track paging remains distinct from drag.
    pub(crate) fn thumb_grab_offset(
        self,
        max_scroll: usize,
        scroll_offset: usize,
        click_y: u16,
    ) -> Option<usize> {
        if self.thumb_height == 0 || max_scroll == 0 {
            return None;
        }
        let click_y = click_y as usize;
        let track_end = self.track_start.saturating_add(self.track_height);
        if click_y < self.track_start || click_y >= track_end {
            return None;
        }
        let rel_y = click_y - self.track_start;
        let thumb_top = self.thumb_top(max_scroll, scroll_offset);
        let thumb_end = thumb_top.saturating_add(self.thumb_height);
        if rel_y >= thumb_top && rel_y < thumb_end {
            Some(rel_y - thumb_top)
        } else {
            None
        }
    }

    /// Map a pointer row to the scroll offset while preserving the point that
    /// was grabbed inside the thumb. The thumb top, rather than the pointer,
    /// is clamped to the usable track so dragging beyond either end reaches
    /// the corresponding scroll bound without a jump.
    pub(crate) fn scroll_offset_for_drag(
        self,
        max_scroll: usize,
        drag_y: u16,
        grab_offset: usize,
    ) -> Option<usize> {
        let available_track = self.track_height.saturating_sub(self.thumb_height);
        if available_track == 0 || max_scroll == 0 {
            return None;
        }
        let rel_y = (drag_y as usize).saturating_sub(self.track_start);
        let thumb_top = rel_y.saturating_sub(grab_offset).min(available_track);
        Some(thumb_top.saturating_mul(max_scroll) / available_track)
    }
}

/// Bounded, local command help overlay. All content is local registry text;
/// no daemon data ever enters this view. Filtering, scrolling, and query
/// editing are managed through delegating methods on `ViewState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpView {
    /// The current lower-cased filter query (user-typed).
    pub query: String,
    /// Pre-built rows for the current query. Rebuilt on query change.
    pub(crate) rows: Vec<crate::help_surface::HelpRow>,
    /// Physical scroll offset into `rows`.
    pub scroll_offset: usize,
}

pub const HELP_MAX_QUERY_CHARS: usize = 60;

impl HelpView {
    /// Create a new overlay with an optional prefilter query (from `/help <query>`).
    pub fn new(prefilter: &str) -> Self {
        let query: String = prefilter
            .chars()
            .filter(|c| !c.is_control())
            .take(HELP_MAX_QUERY_CHARS)
            .collect();
        let rows = crate::help_surface::build_rows(&query);
        Self {
            query,
            rows,
            scroll_offset: 0,
        }
    }

    pub fn is_filtering(&self) -> bool {
        !self.query.is_empty()
    }

    pub fn push_char(&mut self, ch: char) {
        if ch.is_control() || self.query.chars().count() >= HELP_MAX_QUERY_CHARS {
            return;
        }
        self.query.push(ch);
        self.rows = crate::help_surface::build_rows(&self.query);
        self.scroll_offset = 0;
    }

    pub fn backspace(&mut self) {
        if !self.query.is_empty() {
            self.query.pop();
            self.rows = crate::help_surface::build_rows(&self.query);
            self.scroll_offset = 0;
        }
    }

    /// Clear the filter. Returns `true` if a filter was active.
    pub fn clear_query(&mut self) -> bool {
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.rows = crate::help_surface::build_rows(&self.query);
        self.scroll_offset = 0;
        true
    }

    pub fn total_rows(&self) -> usize {
        self.rows.len()
    }

    fn max_scroll(&self, cols: usize, rows: usize) -> usize {
        crate::help_surface::help_geometry(cols, rows, self.total_rows(), 0)
            .map(|g| self.total_rows().saturating_sub(g.list_rows))
            .unwrap_or(0)
    }

    pub fn scroll_up(&mut self, delta: usize, _cols: usize, _rows: usize) {
        self.scroll_offset = self.scroll_offset.saturating_sub(delta);
    }

    pub fn scroll_down(&mut self, delta: usize, cols: usize, rows: usize) {
        let max = self.max_scroll(cols, rows);
        self.scroll_offset = self.scroll_offset.saturating_add(delta).min(max);
    }

    pub fn page_up(&mut self, cols: usize, rows: usize) {
        let list_rows = crate::help_surface::help_geometry(cols, rows, self.total_rows(), 0)
            .map(|g| g.list_rows)
            .unwrap_or(1);
        self.scroll_up(list_rows.saturating_sub(1).max(1), cols, rows);
    }

    pub fn page_down(&mut self, cols: usize, rows: usize) {
        let list_rows = crate::help_surface::help_geometry(cols, rows, self.total_rows(), 0)
            .map(|g| g.list_rows)
            .unwrap_or(1);
        self.scroll_down(list_rows.saturating_sub(1).max(1), cols, rows);
    }

    pub fn home(&mut self) {
        self.scroll_offset = 0;
    }

    pub fn end(&mut self, cols: usize, rows: usize) {
        let max = self.max_scroll(cols, rows);
        self.scroll_offset = max;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScrollAnchor {
    entry_id: String,
    entry_index: usize,
    visual_subrow: usize,
}

/// F6a4 — the identity of the provider attempt whose observation would be
/// current. Established by a `provider_request` frame; a completion is shown
/// only when every field it names agrees with this identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContextRequest {
    pub(crate) request_id: String,
    pub(crate) turn_id: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) context_n: u64,
}

/// F6a4 — the provider-reported input of ONE completed request against the
/// window frozen for that request at dispatch.
///
/// The three input dimensions are disjoint when the provider reports them this
/// way (Anthropic); inclusive routes report a total only. `window: None` means
/// no trustworthy window exists FOR THIS REQUEST — the label renders `?`, it is
/// never estimated, borrowed from another request, or mixed with the picker's
/// model-only list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContextObservation {
    /// Uncounted input (Anthropic) or the full inclusive prompt count (OpenAI,
    /// Gemini).
    pub(crate) input_tokens: u64,
    pub(crate) cache_read_input_tokens: Option<u64>,
    pub(crate) cache_creation_input_tokens: Option<u64>,
    pub(crate) output_tokens: Option<u64>,
    /// Denominator frozen at dispatch; `None` = unknown for this request.
    pub(crate) context_window: Option<u64>,
}

impl ContextObservation {
    /// The meter numerator: whatever input the provider reported, summed in
    /// exact `u128` arithmetic so every counter and the ×100 fit.
    pub(crate) fn total_input_tokens(&self) -> u128 {
        u128::from(self.input_tokens)
            + u128::from(self.cache_read_input_tokens.unwrap_or(0))
            + u128::from(self.cache_creation_input_tokens.unwrap_or(0))
    }

    /// Honest context-window percentage label: `?` when the frozen window is
    /// unknown or zero, `"0%"` when zero input tokens were reported, an exact
    /// whole-number percentage when `tokens * 100` divides the window evenly
    /// (preserving exact `u128` arithmetic even above 100%), and high-precision
    /// decimal formatting otherwise so small turns on 1M-token models never
    /// appear stuck at `"0%"`.
    pub(crate) fn percent_label(&self) -> String {
        let Some(window) = self.context_window.filter(|&w| w > 0) else {
            return "?".to_owned();
        };
        let tokens = self.total_input_tokens();
        if tokens == 0 {
            return "0%".to_owned();
        }
        let window_u128 = u128::from(window);
        if (tokens * 100).is_multiple_of(window_u128) {
            return format!("{}%", tokens * 100 / window_u128);
        }
        let pct = (tokens as f64) * 100.0 / (window_u128 as f64);
        if pct < 0.01 {
            format!("{:.3}%", pct.max(0.001))
        } else if pct < 10.0 {
            format!("{pct:.2}%")
        } else {
            format!("{pct:.1}%")
        }
    }
}

/// Daemon effects policy, not a grant to mutate the current workspace.
/// `Staged` is "Manual" (approval for each write); `Project` is "Auto"
/// (workspace mutations enabled and approval-free); `Machine` is "Full"
/// (direct host execution and full file access).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerEffectsPosture {
    Off,
    Staged,
    Project,
    Machine,
}

/// Discrete effort planned for the next main request, not a send receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerEffort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    On,
}

impl ComposerEffort {
    /// Exact wire names only; anything else is not a level.
    pub(crate) fn from_wire(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::Xhigh,
            "max" => Self::Max,
            "on" => Self::On,
            _ => return None,
        })
    }

    /// The word beside the model name.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::None => "no reasoning",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "very high",
            Self::Max => "maximum",
            Self::On => "reasoning on",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerMetadata {
    pub model_revision: u64,
    pub effects_posture: ComposerEffectsPosture,
    pub planned_effort: Option<ComposerEffort>,
    /// What the selected model accepts, when the daemon says so.
    pub inputs: Option<ComposerInputs>,
}

/// Whether the model accepts one kind of file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputFact {
    /// `None`: nobody says.
    pub accepted: Option<bool>,
    /// The person set `accepted`; otherwise the service reported it.
    pub by_person: bool,
    /// Kepik can transmit this kind on the current connection.
    pub sendable: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ComposerInputs {
    pub images: InputFact,
    pub video: InputFact,
    pub audio: InputFact,
    pub files: InputFact,
}

pub struct ViewState {
    pub(crate) settings: Option<crate::settings::Settings>,
    pub(crate) connection_name: String,
    pub(crate) turn_steps: u32,
    /// Local, bounded command help surface. It never contains daemon data.
    pub help: Option<HelpView>,
    /// Local GitHub issue draft panel. It carries only the daemon-built URL,
    /// the daemon's error, and a pending flag; it never contains a report
    /// assembled by this client.
    pub(crate) report_panel: Option<crate::report::ReportPanel>,
    /// Local model-catalog snapshot and picker cursor. The daemon owns the
    /// catalog and the applied model; this is disposable view state.
    pub(crate) model_picker: Option<ModelPicker>,
    /// Focused L3 island for the daemon's pending gate; mirrors
    /// `ProjectionReducer::pending_gate` plus local cursor state only.
    pub(crate) gate_modal: Option<crate::gate_modal::GateModal>,
    /// Session switcher island (`/sessions`, `/new`, startup). Local cursor
    /// and filter only; the listing is a daemon snapshot.
    pub(crate) session_switcher: Option<crate::session_switcher::SessionSwitcher>,
    /// Local inspector island (queue/tasks/review/context/debug views).
    pub(crate) inspector: Option<crate::inspector::Inspector>,
    /// Slash-command palette, open while the composer holds a `/command`.
    pub(crate) palette: Option<crate::palette::Palette>,
    /// Display copy of the reducer's authoritative queue snapshot, so the
    /// inspector can paint it. Replaced only by `apply_queue_snapshot`.
    pub(crate) queue_items: Vec<serde_json::Value>,
    /// Compatibility projection for existing consumers. Durable/session truth
    /// is supplied by the daemon reducer; this is only the speech index.
    pub turns: Vec<Turn>,
    /// Source ledger. Direct edits must be followed by `recompute_layout`;
    /// normal mutators invalidate the affected suffix themselves.
    pub entries: Vec<LedgerEntry>,
    pub wrapped_lines: Vec<RenderLine>,
    /// Ledger mutations update these indices before layout batching. Only
    /// running or changed cards can have a new client-observed time sample.
    running_tools: BTreeSet<usize>,
    dirty_tools: BTreeSet<usize>,
    timed_cards: HashMap<String, TimedCardRows>,
    pub(crate) next_tool_change: Option<std::time::Instant>,
    #[cfg(test)]
    sampled_cards: usize,
    #[cfg(test)]
    built_cards: usize,
    #[cfg(test)]
    reflows: usize,
    entry_line_starts: Vec<usize>,
    layout_width: u16,
    layout_theme: Option<Theme>,
    pub line_markers: Vec<Option<char>>,
    pub line_rails: Vec<bool>,
    /// Per-line rail ink override: `None` falls back to the primary rail in
    /// the renderer. Activity/Gate rails take their outcome tone so a denied
    /// card never shares the success card's rail color (spec §6.2).
    pub line_rail_inks: Vec<Option<crossterm::style::Color>>,
    pub scroll_offset: usize,
    pub viewport_height: usize,
    pub total_lines: usize,
    pub max_scroll_offset: usize,
    scroll_anchor: Option<ScrollAnchor>,
    pub sticky_scroll: bool,
    /// Locally unseen transcript rows accumulated while the view was scrolled up.
    /// This is a presentation hint, not daemon event or journal authority.
    pub pending_new_content: usize,
    /// Active case-insensitive transcript find query, if any.
    find_query: Option<String>,
    /// Wrapped-line indices containing the active find query.
    find_hits: Vec<usize>,
    /// Index into `find_hits` for the currently selected hit.
    find_current: Option<usize>,
    pub terminal_width: u16,
    pub terminal_height: u16,
    pub generation: GenerationState,
    /// The wait before a new attempt, scoped to the current provider request.
    pub(crate) provider_retry: Option<crate::service::ProviderRetry>,
    pub spinner_phase: usize,
    pub queue_depth: usize,
    /// Latest complete daemon TODO snapshot. It is replaced atomically; the
    /// TUI never appends, merges, or infers tasks locally.
    pub tasks: Vec<TaskItem>,
    /// Public notes only, shown alongside the plan in the Tasks inspector.
    pub working_notes: Vec<WorkingNote>,
    /// Latest complete daemon completion-review snapshot. Absent review
    /// frames preserve the prior snapshot; malformed frames are rejected by
    /// the reducer before this field is changed.
    pub review: Option<ReviewSnapshot>,
    /// Bounded Sub-Agents vNext swarm projection (tree, territory leases,
    /// steering history, reported token/step budgets, and evidence reports).
    pub swarm: SwarmView,
    /// Bounded DeepThink vNext reasoning & sources projection (depth regime,
    /// pipeline phase, provenance pointers, scratchpad refs, falsification
    /// outcomes, `<nullspace>` omissions, and budget counters).
    pub deepthink: DeepThinkView,
    /// Latest daemon-reported error event. This is retained independently of
    /// generation state so a later successful turn cannot erase failure context.
    pub latest_error: Option<String>,
    /// Daemon-provided attach metadata. Missing fields stay absent for
    /// compatibility with older daemons; the TUI does not infer values.
    pub model: Option<String>,
    pub(crate) composer: Option<ComposerMetadata>,
    /// Daemon-reported working directory from the session meta event. It is
    /// projected only when the wire field is an explicit string; no local cwd
    /// is substituted, so deterministic captures remain honest.
    pub cwd: Option<String>,
    pub owner: Option<String>,
    pub view_only: Option<bool>,
    /// Daemon-reported cumulative usage. Missing dimensions remain unknown;
    /// the TUI never estimates tokens or derives billing locally.
    pub usage_in: Option<u64>,
    pub usage_out: Option<u64>,
    pub usage_requests: Option<u64>,
    /// Marty UX wave D8: the model catalog window retained across picker
    /// closes, `id -> context_length`. The picker snapshot is disposable view
    /// state and is dropped on close, so a context-percentage denominator
    /// needs its own bounded copy. Populated from daemon catalog probes only;
    /// a model absent from the map renders `?` (unknown window), never a
    /// guessed value. Capped at `models::MAX_MODEL_ENTRIES`.
    ///
    /// F6a4: this map is a MODEL-ONLY list and carries no endpoint, credential,
    /// or route provenance, so it is never the meter's denominator. It still
    /// backs the plain window display when no request-scoped window exists.
    pub(crate) catalog_windows: HashMap<String, u64>,
    /// F6a4 — the reported input of the CURRENT provider request, projected
    /// from the daemon's request-scoped completion witness. `None` while no
    /// attempt has completed with a reported input.
    pub(crate) context_observation: Option<ContextObservation>,
    /// Latest daemon-reported terminal stop reason. It is projected only from
    /// a terminal `turn_end` event; attach responses do not expose session
    /// state and therefore cannot establish this value.
    pub stop_reason: Option<String>,
    /// Presentation-only bounded summary mode. This never changes the ledger,
    /// reducer projections, scroll position, or find state.
    pub focus_mode: bool,
    /// Default thinking-body visibility. Collapsed entries keep only a heading.
    pub show_thinking: bool,
    /// Automatic: open the card whose text is still arriving. Without effect
    /// while `show_thinking` opens them all.
    follow_thinking: bool,
    /// Explicit states that win over the default, keyed by the reducer's
    /// ledger ID.
    thinking_choices: HashMap<String, bool>,
    /// The person's earlier choices in this session, by response ID.
    saved_thinking: HashMap<String, bool>,
    /// A choice made since the last `take_thinking_choice`.
    new_thinking_choice: Option<(String, bool)>,
    /// Ledger ID of the reasoning that is still arriving.
    live_thinking: Option<String>,
    deferred_thinking: Option<usize>,
    reasoning: HashMap<String, crate::reasoning::ReasoningCard>,
    /// Off in deterministic captures, whose bytes must not depend on a clock.
    show_reasoning_time: bool,
    /// Locally collapses activity bodies while preserving each activity row's
    /// marker, status, receipt, and diff counts. It never changes source
    /// ledger entries, daemon projections, or the focus surface.
    pub show_activity_details: bool,
    /// Per-item overrides whose expanded state is inverted relative to the
    /// global `show_activity_details` / `tool_groups_expanded` flags. Single
    /// cards use their ledger entry ID; quiet groups use `"group:<first_id>"`.
    toggled_activity_ids: BTreeSet<String>,
    /// Per-wrapped-line clickable activity disclosure target (card header or
    /// quiet-group summary row), parallel to `wrapped_lines`.
    line_click_targets: Vec<Option<ActivityClickTarget>>,
    /// Tool card verbosity level (Quiet / Normal / Chatty).
    pub verbosity: crate::prefs::Verbosity,
    /// When true, quiet-tool groups are rendered as their individual members.
    pub tool_groups_expanded: bool,
    /// Structural glyph tier for ledger presentation (cards, diffs, Markdown
    /// boxes). Set from the capability profile; source text is untouched.
    pub glyph_tier: crate::capability::GlyphTier,
    /// Attached session identifier, reported by the daemon at attach time.
    /// Presentation only: the header paints its shortened form when present
    /// and stays silent when the daemon did not report one.
    pub session_id: Option<String>,
    /// Ledger and speech indexes of the last assistant row edited. Both
    /// lists are append-only until a transcript clear or direct ledger edit.
    last_assistant_edit: Option<(usize, usize)>,
    /// Nesting depth for batched layout updates (replay or burst stream drain).
    /// While > 0, `reflow_from` records the earliest dirty entry index and
    /// defers wrapping/markdown work until `end_layout_batch`.
    layout_batch_depth: usize,
    deferred_reflow_from: Option<usize>,
    deferred_content_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationState {
    Idle,
    Waiting,
    Generating,
    Suspended,
    Error,
}

impl ViewState {
    pub fn new(terminal_width: u16, terminal_height: u16) -> Self {
        let mut state = Self {
            settings: None,
            connection_name: "Default".into(),
            turn_steps: 120,
            help: None,
            report_panel: None,
            model_picker: None,
            gate_modal: None,
            session_switcher: None,
            inspector: None,
            palette: None,
            queue_items: Vec::new(),
            turns: Vec::new(),
            entries: Vec::new(),
            wrapped_lines: Vec::new(),
            timed_cards: HashMap::new(),
            next_tool_change: None,
            running_tools: BTreeSet::new(),
            dirty_tools: BTreeSet::new(),
            #[cfg(test)]
            sampled_cards: 0,
            #[cfg(test)]
            built_cards: 0,
            entry_line_starts: Vec::new(),
            layout_width: terminal_width,
            layout_theme: None,
            line_markers: Vec::new(),
            line_rails: Vec::new(),
            line_rail_inks: Vec::new(),
            scroll_offset: 0,
            viewport_height: field_height(usize::from(terminal_height)),
            total_lines: 0,
            max_scroll_offset: 0,
            scroll_anchor: None,
            sticky_scroll: true,
            pending_new_content: 0,
            find_query: None,
            find_hits: Vec::new(),
            find_current: None,
            terminal_width,
            terminal_height,
            generation: GenerationState::Idle,
            provider_retry: None,
            spinner_phase: 0,
            queue_depth: 0,
            tasks: Vec::new(),
            working_notes: Vec::new(),
            review: None,
            swarm: SwarmView::default(),
            deepthink: DeepThinkView::default(),
            latest_error: None,
            model: None,
            composer: None,
            cwd: None,
            owner: None,
            view_only: None,
            usage_in: None,
            usage_out: None,
            usage_requests: None,
            catalog_windows: HashMap::new(),
            context_observation: None,
            stop_reason: None,
            focus_mode: false,
            show_thinking: false,
            follow_thinking: false,
            thinking_choices: HashMap::new(),
            saved_thinking: HashMap::new(),
            new_thinking_choice: None,
            live_thinking: None,
            deferred_thinking: None,
            reasoning: HashMap::new(),
            show_reasoning_time: true,
            #[cfg(test)]
            reflows: 0,
            show_activity_details: false,
            toggled_activity_ids: BTreeSet::new(),
            line_click_targets: Vec::new(),
            verbosity: crate::prefs::Verbosity::Normal,
            tool_groups_expanded: false,
            glyph_tier: crate::capability::GlyphTier::UnicodeSafe,
            session_id: None,
            last_assistant_edit: None,
            layout_batch_depth: 0,
            deferred_reflow_from: None,
            deferred_content_changed: false,
        };
        state.recompute_layout(&Theme::load());
        state
    }

    /// Validated policy and planned effort for `model`, if the daemon provided
    /// them for this confirmed selection. Neither is an execution guarantee.
    pub fn composer_metadata(&self) -> Option<&ComposerMetadata> {
        self.composer.as_ref()
    }

    /// Whether any modal island currently owns the screen (design spec §6.12).
    /// While one is open the scrollbar is hidden and wheel and drag events are
    /// ignored, so a pointer can never scroll content underneath a gate.
    pub fn modal_open(&self) -> bool {
        self.settings.is_some()
            || self.help.is_some()
            || self.report_panel.is_some()
            || self.gate_modal.is_some()
            || self.session_switcher.is_some()
            || self.inspector.is_some()
            || self.model_picker.is_some()
            || self.palette.is_some()
    }

    /// First painted transcript row (top of screen; notices dock above the composer).
    pub(crate) fn field_top(&self) -> usize {
        FIELD_TOP
    }

    /// Row just past the transcript field (directly above the composer-docked notice band).
    pub(crate) fn field_end(&self) -> usize {
        field_end_for_height(usize::from(self.terminal_height))
    }

    /// Top row of the composer dock: re-anchored to the true bottom edge.
    #[cfg(test)]
    pub(crate) fn dock_y(&self) -> usize {
        // Marty UX wave D4: the slim status lane owns the last row, BELOW the
        // composer, so the dock sits one row higher than the bottom edge.
        dock_y_for_height(usize::from(self.terminal_height))
    }

    /// Row of the single notice/error/toast band, directly above the composer.
    #[cfg(test)]
    pub(crate) fn notice_row(&self) -> usize {
        notice_row_for_height(usize::from(self.terminal_height))
    }

    /// Marty UX wave D4: the slim status lane's own row — the last row of the
    /// frame, below the composer dock.
    #[cfg(test)]
    pub(crate) fn status_row(&self) -> usize {
        usize::from(self.terminal_height).saturating_sub(STATUS_ROWS)
    }

    /// Marty UX wave D8 — the real context-window percentage, three honest
    /// states only: `–` when no provider input has been reported for the
    /// current request, `?` when input WAS reported but the window attributable
    /// to that request is unknown, and a whole-number percentage otherwise.
    ///
    /// F6a4: the numerator is the provider-reported input of ONE request
    /// (uncached input plus the disjoint cache dimensions the provider reports)
    /// and the denominator is the window frozen for that same request at
    /// dispatch. Neither the legacy per-turn usage sample nor the model-only
    /// picker list is used here — they describe different things and are never
    /// mixed into this label.
    pub(crate) fn ctx_percent_label(&self) -> String {
        match &self.context_observation {
            Some(observation) => observation.percent_label(),
            None => "–".to_owned(),
        }
    }

    pub fn push_turn(&mut self, text: String, is_user: bool, theme: &Theme) {
        let id = format!("speech-{}", self.entries.len());
        self.push_turn_with_id(id, text, is_user, theme);
    }

    pub fn push_turn_with_id(
        &mut self,
        id: impl Into<String>,
        text: String,
        is_user: bool,
        theme: &Theme,
    ) {
        self.turns.push(Turn {
            text: text.clone(),
            is_user,
        });
        self.entries.push(LedgerEntry {
            id: id.into(),
            raw_text: text,
            label: None,
            kind: EntryKind::Speech { is_user },
            status: None,
            receipt_id: None,
            diff: None,
            diff_additions: None,
            diff_deletions: None,
            output_omitted_chars: None,
        });
        self.reflow_from(self.entries.len() - 1, theme, true);
    }

    /// Keep a dispatch note separate from the user's words and copied text.
    pub(crate) fn mark_omitted_images(
        &mut self,
        index: usize,
        detail: Option<kepik_types::InputImageOmission>,
        theme: &Theme,
    ) {
        let Some(entry) = self.entries.get_mut(index) else {
            return;
        };
        if matches!(entry.kind, EntryKind::Speech { is_user: true }) {
            entry.status = Some(match detail.map(|d| (d.omitted, d.total)) {
                None => "Some images did not fit. Send fewer at once.".into(),
                Some((1, 1)) => {
                    "This image did not fit. Try a model with a larger context window.".into()
                }
                Some((omitted, total)) if omitted == total => {
                    format!("None of the {total} images were sent. Send them separately.")
                }
                Some((1, total)) => {
                    format!("The first of {total} images was not sent. Send it separately.")
                }
                Some((omitted, total)) => format!(
                    "The first {omitted} of {total} images were not sent. Send them separately."
                ),
            });
            self.reflow_from(index, theme, true);
        }
    }

    pub fn replace_last_assistant(&mut self, text: String, theme: &Theme) {
        if let Some(id) = self
            .entries
            .iter()
            .rev()
            .find(|entry| matches!(entry.kind, EntryKind::Speech { is_user: false }))
            .map(|entry| entry.id.clone())
        {
            self.replace_speech_by_id(&id, text, theme);
        }
    }

    /// Reconcile authoritative assistant text without changing its ledger identity.
    pub fn replace_speech_by_id(&mut self, id: &str, text: String, theme: &Theme) -> bool {
        let matches = |entry: &LedgerEntry| {
            entry.id == id && matches!(entry.kind, EntryKind::Speech { is_user: false })
        };
        // A stream edits the same row for every delta, even when later tool
        // activity has already been appended. Keep the first-match rule.
        let cached = self
            .last_assistant_edit
            .filter(|&(i, _)| self.entries.get(i).is_some_and(matches));
        let Some((index, speech_index)) = cached.or_else(|| {
            let index = self.entries.iter().position(matches)?;
            let speech_index = self.entries[..index]
                .iter()
                .filter(|entry| matches!(entry.kind, EntryKind::Speech { .. }))
                .count();
            Some((index, speech_index))
        }) else {
            return false;
        };
        self.last_assistant_edit = Some((index, speech_index));
        self.entries[index].raw_text.clone_from(&text);
        if let Some(turn) = self.turns.get_mut(speech_index) {
            turn.text = text;
        }
        self.reflow_from(index, theme, true);
        true
    }

    /// A cumulative correction can replace more than one streamed part.
    /// Retain the tool receipts and user messages between the affected rows.
    pub(crate) fn correct_assistant_suffix(&mut self, first: usize, text: &str, theme: &Theme) {
        let mut speech =
            self.entries.iter().enumerate().filter_map(|(i, entry)| {
                matches!(entry.kind, EntryKind::Speech { .. }).then_some(i)
            });
        let keep = |i: usize, body: &mut String| {
            if i == first && !text.is_empty() {
                *body = text.to_owned();
                return true;
            }
            i < first
        };
        self.turns.retain_mut(|turn| {
            speech
                .next()
                .is_none_or(|i| turn.is_user || keep(i, &mut turn.text))
        });
        let mut index = 0;
        self.entries.retain_mut(|entry| {
            let retain = !matches!(entry.kind, EntryKind::Speech { is_user: false })
                || keep(index, &mut entry.raw_text);
            index += 1;
            retain
        });
        self.recompute_layout(theme);
    }

    pub fn push_activity(
        &mut self,
        id: impl Into<String>,
        marker: char,
        text: String,
        status: impl Into<String>,
        theme: &Theme,
    ) {
        self.push_activity_with_receipt(id, marker, text, status, None, theme);
    }

    /// Extend a reasoning card, or replace its whole text.
    pub(crate) fn apply_reasoning(
        &mut self,
        delta: crate::reasoning::ReasoningDelta<'_>,
        replace: bool,
        theme: &Theme,
    ) {
        let index = self
            .entries
            .iter()
            .rposition(|entry| entry.id == delta.id && entry.is_thinking());
        if index.is_none() && delta.text.trim().is_empty() {
            return;
        }
        let was_live = self.live_thinking.as_deref() == Some(delta.id.as_str());
        if !was_live {
            self.finish_thinking(theme);
            self.live_thinking = Some(delta.id.clone());
        }
        let card = self.reasoning.entry(delta.id.clone()).or_default();
        if card.response_id.is_empty() {
            card.response_id = delta.response_id.to_owned();
            if let Some(&open) = self.saved_thinking.get(delta.response_id) {
                self.thinking_choices.insert(delta.id.clone(), open);
            }
        }
        card.raw = delta.raw;
        card.elapsed_ms = card.elapsed_ms.max(delta.elapsed_ms);
        let Some(index) = index else {
            self.push_activity(delta.id, '~', delta.text.to_owned(), "thinking", theme);
            return;
        };
        if replace {
            card.body.clear();
            self.entries[index].raw_text = delta.text.to_owned();
        } else {
            self.entries[index].raw_text.push_str(delta.text);
        }
        // The text of a folded card owns no painted rows.
        if !was_live || self.thinking_open(&delta.id) {
            if was_live && !self.sticky_scroll && !self.entry_in_view(index) {
                self.deferred_thinking = Some(index);
                return;
            }
            self.reflow_from(index, theme, true);
        }
    }

    /// Keep incoming text in the ledger while its live card is off screen.
    pub(crate) fn show_pending_reasoning(&mut self, theme: &Theme) -> bool {
        let Some(index) = self.deferred_thinking else {
            return false;
        };
        if !self.sticky_scroll && !self.entry_in_view(index) {
            return false;
        }
        self.deferred_thinking = None;
        self.reflow_from(index, theme, true);
        true
    }

    /// The answer, a tool or the end of the turn has arrived.
    pub(crate) fn finish_thinking(&mut self, theme: &Theme) {
        let Some(id) = self.live_thinking.take() else {
            return;
        };
        let Some(index) = self
            .entries
            .iter()
            .rposition(|entry| entry.id == id && entry.is_thinking())
        else {
            return;
        };
        // Do not fold a card away from someone who scrolled up to read it.
        if self.follow_thinking && !self.sticky_scroll && self.entry_in_view(index) {
            self.thinking_choices.entry(id).or_insert(true);
        }
        self.reflow_from(index, theme, false);
    }

    fn entry_in_view(&self, index: usize) -> bool {
        self.entry_rows(index).is_some_and(|rows| {
            rows.start < self.scroll_offset + self.viewport_height && rows.end > self.scroll_offset
        })
    }

    fn entry_rows(&self, index: usize) -> Option<std::ops::Range<usize>> {
        let start = *self.entry_line_starts.get(index)?;
        let end = self
            .entry_line_starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.wrapped_lines.len());
        Some(start..end)
    }

    fn thinking_open(&self, id: &str) -> bool {
        self.thinking_choices.get(id).copied().unwrap_or(
            self.show_thinking
                || (self.follow_thinking && self.live_thinking.as_deref() == Some(id)),
        )
    }

    /// Insert or reconcile an activity row with optional daemon receipt
    /// metadata. `None` deliberately preserves an existing receipt so legacy
    /// frames cannot erase metadata received from a newer daemon.
    pub fn push_activity_with_receipt(
        &mut self,
        id: impl Into<String>,
        marker: char,
        text: String,
        status: impl Into<String>,
        receipt_id: Option<String>,
        theme: &Theme,
    ) {
        self.push_activity_with_projection(id, marker, text, status, receipt_id, None, None, theme);
    }

    /// Insert or reconcile an activity row with optional daemon receipt and
    /// diff projections. `None` deliberately preserves an existing value so
    /// legacy frames cannot erase metadata received from a newer daemon.
    #[allow(clippy::too_many_arguments)]
    pub fn push_activity_with_projection(
        &mut self,
        id: impl Into<String>,
        marker: char,
        text: String,
        status: impl Into<String>,
        receipt_id: Option<String>,
        diff: Option<String>,
        output_omitted_chars: Option<usize>,
        theme: &Theme,
    ) {
        let id = id.into();
        let status = status.into();
        let counts = diff.as_deref().map(diff_line_counts);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && matches!(entry.kind, EntryKind::Activity { .. }))
        {
            if status == "running" && self.entries[index].label.is_none() {
                self.entries[index].label = Some(text.clone());
            }
            self.entries[index].raw_text = text;
            if let Some(card) = self.reasoning.get_mut(&id) {
                card.body.clear();
            }
            self.entries[index].output_omitted_chars = output_omitted_chars;
            self.entries[index].kind = EntryKind::Activity { marker };
            self.entries[index].status = Some(status);
            if receipt_id.is_some() {
                self.entries[index].receipt_id = receipt_id;
            }
            if let Some(diff) = diff {
                let (additions, deletions) = diff_line_counts(&diff);
                self.entries[index].diff = Some(diff);
                self.entries[index].diff_additions = Some(additions);
                self.entries[index].diff_deletions = Some(deletions);
            }
            self.reflow_from(index, theme, true);
            return;
        }
        // A running row's text is the call's intent; keep it as the card
        // headline once the result body arrives.
        let label = (status == "running").then(|| text.clone());
        self.entries.push(LedgerEntry {
            id,
            raw_text: text,
            label,
            kind: EntryKind::Activity { marker },
            status: Some(status),
            receipt_id,
            diff_additions: counts.map(|value| value.0),
            diff_deletions: counts.map(|value| value.1),
            diff,
            output_omitted_chars,
        });
        self.reflow_from(self.entries.len() - 1, theme, true);
    }

    pub fn update_activity(&mut self, id: &str, status: impl Into<String>, theme: &Theme) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && matches!(entry.kind, EntryKind::Activity { .. }))
        {
            self.entries[index].status = Some(status.into());
            self.reflow_from(index, theme, true);
        }
    }

    /// Reconcile a daemon tool result with its action row. A non-empty result
    /// body replaces the action label; an empty body leaves that label visible
    /// while still projecting the authoritative outcome status.
    pub fn update_activity_result(
        &mut self,
        call_id_or_activity_id: &str,
        result_text: &str,
        status: impl Into<String>,
        theme: &Theme,
    ) -> bool {
        self.update_activity_result_with_receipt(
            call_id_or_activity_id,
            result_text,
            status,
            None,
            theme,
        )
    }

    /// Reconcile a tool result and project its optional daemon receipt ID.
    /// Receipt metadata is not identity: an absent field leaves an existing
    /// value untouched for compatibility with legacy result frames.
    pub fn update_activity_result_with_receipt(
        &mut self,
        call_id_or_activity_id: &str,
        result_text: &str,
        status: impl Into<String>,
        receipt_id: Option<String>,
        theme: &Theme,
    ) -> bool {
        let (preview, omitted) = bounded_tool_output(result_text);
        self.update_activity_result_with_projection(
            call_id_or_activity_id,
            &preview,
            status,
            receipt_id,
            None,
            omitted,
            theme,
        )
    }

    /// Reconcile a tool result and project its optional daemon receipt and
    /// diff metadata. Neither field is identity: an absent value leaves an
    /// existing projection untouched for compatibility with legacy frames.
    #[allow(clippy::too_many_arguments)]
    pub fn update_activity_result_with_projection(
        &mut self,
        call_id_or_activity_id: &str,
        result_text: &str,
        status: impl Into<String>,
        receipt_id: Option<String>,
        diff: Option<String>,
        output_omitted_chars: Option<usize>,
        theme: &Theme,
    ) -> bool {
        let activity_id = if call_id_or_activity_id.starts_with("activity:") {
            call_id_or_activity_id.to_owned()
        } else {
            format!("activity:{call_id_or_activity_id}")
        };
        let Some(index) = self.entries.iter().position(|entry| {
            entry.id == activity_id && matches!(entry.kind, EntryKind::Activity { .. })
        }) else {
            return false;
        };
        if !result_text.is_empty() {
            let entry = &mut self.entries[index];
            // The first result keeps the intent as the card headline.
            if entry.label.is_none() && !entry.raw_text.is_empty() && entry.raw_text != result_text
            {
                entry.label = Some(std::mem::take(&mut entry.raw_text));
            }
            entry.raw_text = result_text.to_owned();
        }
        self.entries[index].status = Some(status.into());
        if receipt_id.is_some() {
            self.entries[index].receipt_id = receipt_id;
        }
        if let Some(diff) = diff {
            let (additions, deletions) = diff_line_counts(&diff);
            self.entries[index].diff = Some(diff);
            self.entries[index].diff_additions = Some(additions);
            self.entries[index].diff_deletions = Some(deletions);
        }
        if output_omitted_chars.is_some() || !result_text.is_empty() {
            self.entries[index].output_omitted_chars = output_omitted_chars;
        }
        self.reflow_from(index, theme, true);
        true
    }

    /// Put the name of a started child in the headline of its call. The caller
    /// updates the row next, which lays it out again.
    pub(crate) fn name_launch(&mut self, call_id: &str, handle: &str) {
        let name = self.swarm.agent_name(handle);
        let id = format!("activity:{call_id}");
        if let Some(entry) = self.entries.iter_mut().rfind(|entry| entry.id == id) {
            let label = entry.label.as_deref().unwrap_or_default();
            let (tool, target) = crate::tool_grouping::tool_and_target(label);
            if tool == "spawn" && !target.starts_with(name) {
                let label = format!("{tool} {name}: {target}");
                if entry.raw_text.trim() == entry.label.as_deref().unwrap_or_default() {
                    entry.raw_text.clone_from(&label);
                }
                entry.label = Some(label);
            }
        }
    }

    pub fn update_gate(&mut self, id: &str, status: impl Into<String>, theme: &Theme) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && matches!(entry.kind, EntryKind::Gate))
        {
            self.entries[index].status = Some(status.into());
            self.reflow_from(index, theme, true);
        }
    }

    /// Record a resolved ask: the decision word is the status (so the
    /// outcome tone reads success, not the uncertain voice) and the answer
    /// itself joins the entry body as a fact.
    pub fn update_gate_answer(&mut self, id: &str, answer: &str, theme: &Theme) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && matches!(entry.kind, EntryKind::Gate))
        {
            self.entries[index].status = Some("answered".to_owned());
            let body = &mut self.entries[index].raw_text;
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str("answer: ");
            body.push_str(answer);
            self.reflow_from(index, theme, true);
        }
    }

    /// Insert or reconcile a bounded, static compaction receipt. The receipt
    /// intentionally has no source text: summary/facts fields from the
    /// journal are never retained or rendered by the TUI.
    pub fn push_compact_receipt(
        &mut self,
        id: impl Into<String>,
        covers: Option<u64>,
        upto_n: Option<u64>,
        theme: &Theme,
    ) {
        let id = id.into();
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && matches!(entry.kind, EntryKind::Compact { .. }))
        {
            self.entries[index].kind = EntryKind::Compact { covers, upto_n };
            self.entries[index].raw_text.clear();
            self.entries[index].status = None;
            self.entries[index].receipt_id = None;
            self.entries[index].diff = None;
            self.entries[index].diff_additions = None;
            self.entries[index].diff_deletions = None;
            self.reflow_from(index, theme, true);
            return;
        }
        self.entries.push(LedgerEntry {
            id,
            raw_text: String::new(),
            label: None,
            kind: EntryKind::Compact { covers, upto_n },
            status: None,
            receipt_id: None,
            diff: None,
            diff_additions: None,
            diff_deletions: None,
            output_omitted_chars: None,
        });
        self.reflow_from(self.entries.len() - 1, theme, true);
    }

    pub fn push_gate(
        &mut self,
        id: impl Into<String>,
        text: String,
        status: impl Into<String>,
        theme: &Theme,
    ) {
        let id = id.into();
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && matches!(entry.kind, EntryKind::Gate))
        {
            self.entries[index].raw_text = text;
            self.entries[index].status = Some(status.into());
            self.reflow_from(index, theme, true);
            return;
        }
        self.entries.push(LedgerEntry {
            id,
            raw_text: text,
            label: None,
            kind: EntryKind::Gate,
            status: Some(status.into()),
            receipt_id: None,
            diff: None,
            diff_additions: None,
            diff_deletions: None,
            output_omitted_chars: None,
        });
        self.reflow_from(self.entries.len() - 1, theme, true);
    }

    /// Replace the complete authoritative TODO snapshot. Callers must parse
    /// and bound the wire payload before calling this method.
    pub fn replace_tasks(&mut self, tasks: Vec<TaskItem>) {
        self.tasks = tasks;
    }

    /// Forget only locally rendered transcript data. The daemon remains the
    /// authority for history and every non-transcript projection stays intact.
    pub fn clear_visible_transcript(&mut self) {
        self.last_assistant_edit = None;
        self.turns.clear();
        self.entries.clear();
        self.wrapped_lines.clear();
        self.timed_cards.clear();
        self.next_tool_change = None;
        self.running_tools.clear();
        self.dirty_tools.clear();
        self.thinking_choices.clear();
        self.live_thinking = None;
        self.deferred_thinking = None;
        self.reasoning.clear();
        self.toggled_activity_ids.clear();
        self.entry_line_starts.clear();
        self.line_markers.clear();
        self.line_rails.clear();
        self.line_rail_inks.clear();
        self.line_click_targets.clear();
        self.scroll_offset = 0;
        self.total_lines = 0;
        self.max_scroll_offset = 0;
        self.scroll_anchor = None;
        self.sticky_scroll = true;
        self.pending_new_content = 0;
        self.clear_find();
        if self.layout_batch_depth > 0 {
            self.deferred_reflow_from = Some(0);
        }
    }

    /// Coalesce consecutive transcript mutations (replay or burst daemon
    /// frames) into a single suffix reflow when `end_layout_batch` runs.
    pub(crate) fn begin_layout_batch(&mut self) {
        self.layout_batch_depth = self.layout_batch_depth.saturating_add(1);
    }

    /// Flush any deferred reflow accumulated since the matching
    /// `begin_layout_batch`.
    pub(crate) fn end_layout_batch(&mut self, theme: &Theme) {
        if self.layout_batch_depth == 0 {
            return;
        }
        self.layout_batch_depth -= 1;
        if self.layout_batch_depth == 0 {
            if let Some(first) = self.deferred_reflow_from.take() {
                let content_changed = std::mem::take(&mut self.deferred_content_changed);
                self.reflow_from(first, theme, content_changed);
            }
        }
    }

    /// Toggle the local summary surface without touching any durable or
    /// daemon-owned projection. The operation is deliberately reversible.
    pub fn toggle_focus(&mut self) {
        self.focus_mode = !self.focus_mode;
    }

    /// Set all thinking cards to the opposite default, clearing local exceptions.
    pub fn toggle_thinking(&mut self, theme: &Theme) {
        self.show_thinking = !self.show_thinking;
        self.follow_thinking = false;
        self.thinking_choices.clear();
        self.saved_thinking.clear();
        self.new_thinking_choice = None;
        self.reflow_from(0, theme, false);
    }

    pub fn reasoning_view(&self) -> crate::prefs::ReasoningView {
        use crate::prefs::ReasoningView;
        match (self.show_thinking, self.follow_thinking) {
            (true, _) => ReasoningView::Open,
            (false, true) => ReasoningView::Auto,
            (false, false) => ReasoningView::Folded,
        }
    }

    /// Change the default. Cards the person set one by one keep their state.
    pub fn set_reasoning_view(&mut self, view: crate::prefs::ReasoningView, theme: &Theme) {
        use crate::prefs::ReasoningView;
        if view != self.reasoning_view() {
            self.show_thinking = view == ReasoningView::Open;
            self.follow_thinking = view == ReasoningView::Auto;
            self.reflow_from(0, theme, false);
        }
    }

    /// Apply the choices remembered for this session, now and to later cards.
    pub(crate) fn restore_thinking_choices(
        &mut self,
        choices: HashMap<String, bool>,
        theme: &Theme,
    ) {
        for (id, card) in &self.reasoning {
            if let Some(&open) = choices.get(&card.response_id) {
                self.thinking_choices.insert(id.clone(), open);
            }
        }
        self.saved_thinking = choices;
        self.reflow_from(0, theme, false);
    }

    /// The choice to remember after a click or key: response ID and state.
    pub(crate) fn take_thinking_choice(&mut self) -> Option<(String, bool)> {
        self.new_thinking_choice.take()
    }

    pub(crate) fn set_reasoning_time(&mut self, shown: bool, theme: &Theme) {
        if self.show_reasoning_time != shown {
            self.show_reasoning_time = shown;
            self.reflow_from(0, theme, false);
        }
    }

    /// The reasoning card nearest the viewport. On screen the lowest one wins,
    /// because it is the one next to the newest text.
    pub(crate) fn nearest_thinking_card(&self) -> Option<&str> {
        let top = self.scroll_offset;
        let bottom = top + self.viewport_height;
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.has_thinking_summary())
            .filter_map(|(index, entry)| Some((entry, self.entry_rows(index)?)))
            .min_by_key(|(_, rows)| {
                let distance = if rows.end <= top {
                    top + 1 - rows.end
                } else {
                    (rows.start + 1).saturating_sub(bottom)
                };
                (distance, std::cmp::Reverse(rows.start))
            })
            .map(|(entry, _)| entry.id.as_str())
    }

    /// Painted width of the heading at `row`, for pointer hits.
    pub(crate) fn thinking_heading_width(&self, row: usize) -> usize {
        self.wrapped_lines.get(row).map_or(0, |line| {
            line.spans
                .iter()
                .map(|span| unicode_width::UnicodeWidthStr::width(span.text.as_str()))
                .sum()
        })
    }

    /// Resolve an absolute wrapped transcript row to a thinking heading's
    /// ledger ID. Body and spacer rows are not hits. The caller owns screen
    /// coordinate conversion and overlay/column checks.
    pub fn thinking_card_at_row(&self, row: usize) -> Option<&str> {
        if row >= self.wrapped_lines.len() {
            return None;
        }
        // Skipped entries can share a start with the entry that actually
        // paints here. If it is a thinking heading, it owns the last slot
        // at this offset: it always occupies at least one row.
        let index = self
            .entry_line_starts
            .partition_point(|start| *start <= row)
            .checked_sub(1)?;
        let entry = self.entries.get(index)?;
        (self.entry_line_starts[index] == row && entry.has_thinking_summary())
            .then_some(entry.id.as_str())
    }

    /// Toggle one thinking card by ledger ID. Returns false for stale IDs or
    /// entries without displayable summary text.
    pub fn toggle_thinking_card(&mut self, id: &str, theme: &Theme) -> bool {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && entry.has_thinking_summary())
        else {
            return false;
        };
        let open = !self.thinking_open(id);
        self.thinking_choices.insert(id.to_owned(), open);
        if let Some(card) = self.reasoning.get(id) {
            if !card.response_id.is_empty() {
                self.saved_thinking.insert(card.response_id.clone(), open);
                self.new_thinking_choice = Some((card.response_id.clone(), open));
            }
        }
        self.reflow_from(index, theme, false);
        true
    }

    /// Toggle local activity-body visibility AND quiet-tool grouping together,
    /// clearing any per-card/per-group click overrides so every card and group
    /// follows the new global state cleanly.
    pub fn toggle_activity_details(&mut self, theme: &Theme) {
        self.show_activity_details = !self.show_activity_details;
        self.tool_groups_expanded = self.show_activity_details;
        self.toggled_activity_ids.clear();
        self.reindex_tool_cards();
        self.reflow_from(0, theme, false);
    }

    /// Resolve an absolute wrapped transcript row to a clickable activity card
    /// or quiet-group disclosure target.
    pub fn activity_click_target_at_row(&self, row: usize) -> Option<&ActivityClickTarget> {
        self.line_click_targets.get(row).and_then(Option::as_ref)
    }

    /// Toggle one routine-success activity card or one quiet tool group by
    /// target without affecting any other card or group.
    pub fn toggle_activity_target(&mut self, target: &ActivityClickTarget, theme: &Theme) -> bool {
        match target {
            ActivityClickTarget::Card(id) => {
                let Some(index) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == *id && Self::is_collapsible_activity(entry))
                else {
                    return false;
                };
                if !self.toggled_activity_ids.remove(id) {
                    self.toggled_activity_ids.insert(id.clone());
                }
                self.invalidate_tool_card(index);
                self.reflow_from(index, theme, false);
                true
            }
            ActivityClickTarget::Group(group_key) => {
                let Some(first_id) = group_key.strip_prefix("group:") else {
                    return false;
                };
                let Some(index) = self.entries.iter().position(|entry| entry.id == first_id) else {
                    return false;
                };
                if !self.toggled_activity_ids.remove(group_key) {
                    self.toggled_activity_ids.insert(group_key.clone());
                }
                self.reflow_from(index, theme, false);
                true
            }
        }
    }

    /// Set tool card verbosity level and reflow ledger entries if changed.
    pub fn set_verbosity(&mut self, verbosity: crate::prefs::Verbosity, theme: &Theme) {
        if self.verbosity != verbosity {
            self.verbosity = verbosity;
            self.reindex_tool_cards();
            self.reflow_from(0, theme, false);
        }
    }

    /// Adopt the terminal's structural glyph tier and re-lay the ledger.
    pub fn set_glyph_tier(&mut self, glyph: crate::capability::GlyphTier, theme: &Theme) {
        if self.glyph_tier != glyph {
            self.glyph_tier = glyph;
            self.reindex_tool_cards();
            self.clear_reasoning_rows();
            self.reflow_from(0, theme, false);
        }
    }

    pub fn set_generation(&mut self, generation: GenerationState) {
        self.provider_retry = None;
        self.generation = generation;
    }

    pub fn advance_spinner(&mut self) {
        self.spinner_phase = self.spinner_phase.wrapping_add(1);
    }

    pub fn resize(&mut self, width: u16, height: u16, theme: &Theme) {
        self.terminal_width = width;
        self.terminal_height = height;
        self.viewport_height = field_height(usize::from(height));
        if let Some(help) = self.help.as_mut() {
            // Clamp scroll after resize
            let max = help.max_scroll(width as usize, height as usize);
            help.scroll_offset = help.scroll_offset.min(max);
        }
        self.reflow_from(self.entries.len(), theme, false);
    }

    /// Open the local command help overlay with an optional prefilter query.
    pub fn open_help(&mut self, prefilter: &str) {
        self.help = Some(HelpView::new(prefilter));
    }

    /// Synchronize an open inspector island's Swarm snapshot with `self.swarm`.
    pub(crate) fn sync_inspector_swarm(&mut self) {
        if let Some(inspector) = self.inspector.as_mut() {
            inspector.set_swarm(self.swarm.clone());
        }
    }

    /// Open the inspector island directly on the Sub-Agents vNext Swarm cockpit
    /// tab, synchronized with the current bounded `self.swarm` projection.
    pub fn open_swarm_inspector(&mut self) {
        crate::inspector::open_tab(&mut self.inspector, crate::inspector::InspectorTab::Swarm);
        self.sync_inspector_swarm();
    }

    /// Render the Swarm inspector island onto a fresh cell surface and return
    /// its visible rows. Useful for deterministic layout and accessibility tests.
    pub fn render_swarm_inspector_lines(
        &self,
        cols: usize,
        rows: usize,
        glyph: crate::capability::GlyphTier,
        theme: &Theme,
    ) -> Vec<String> {
        crate::inspector::render_swarm_inspector_text(self, cols, rows, glyph, theme)
    }

    /// Synchronize an open inspector island's DeepThink Reasoning snapshot with
    /// `self.deepthink`.
    pub(crate) fn sync_inspector_deepthink(&mut self) {
        if let Some(inspector) = self.inspector.as_mut() {
            inspector.set_deepthink(self.deepthink.clone());
        }
    }

    /// Open the inspector island directly on the DeepThink vNext Reasoning /
    /// Sources tab, synchronized with the current bounded `self.deepthink`
    /// projection.
    pub fn open_reasoning_inspector(&mut self) {
        crate::inspector::open_tab(
            &mut self.inspector,
            crate::inspector::InspectorTab::Reasoning,
        );
        self.sync_inspector_deepthink();
    }

    /// Render the Reasoning / Sources inspector island onto a fresh cell
    /// surface and return its visible rows.
    pub fn render_reasoning_inspector_lines(
        &self,
        cols: usize,
        rows: usize,
        glyph: crate::capability::GlyphTier,
        theme: &Theme,
    ) -> Vec<String> {
        crate::inspector::render_reasoning_inspector_text(self, cols, rows, glyph, theme)
    }

    /// Render a single ledger entry through the semantic M3E tool-card
    /// renderer and return its visible text rows.
    pub fn render_tool_card_lines(
        entry: &LedgerEntry,
        width: usize,
        glyph: crate::capability::GlyphTier,
        expanded: bool,
        theme: &Theme,
    ) -> Vec<RenderLine> {
        let marker = match entry.kind {
            EntryKind::Activity { marker } => marker,
            EntryKind::Gate => '?',
            _ => '>',
        };
        crate::tool_card::card_lines(
            entry,
            &crate::tool_card::CardContext {
                theme,
                glyph,
                width,
                marker,
                expanded,
            },
        )
    }

    pub fn close_help(&mut self) {
        self.help = None;
    }

    pub fn help_page_up(&mut self) {
        if let Some(help) = self.help.as_mut() {
            help.page_up(self.terminal_width as usize, self.terminal_height as usize);
        }
    }

    pub fn help_page_down(&mut self) {
        if let Some(help) = self.help.as_mut() {
            help.page_down(self.terminal_width as usize, self.terminal_height as usize);
        }
    }

    pub fn help_scroll_up(&mut self) {
        if let Some(help) = self.help.as_mut() {
            help.scroll_up(
                1,
                self.terminal_width as usize,
                self.terminal_height as usize,
            );
        }
    }

    pub fn help_scroll_down(&mut self) {
        if let Some(help) = self.help.as_mut() {
            help.scroll_down(
                1,
                self.terminal_width as usize,
                self.terminal_height as usize,
            );
        }
    }

    pub fn help_home(&mut self) {
        if let Some(help) = self.help.as_mut() {
            help.home();
        }
    }

    pub fn help_end(&mut self) {
        if let Some(help) = self.help.as_mut() {
            help.end(self.terminal_width as usize, self.terminal_height as usize);
        }
    }

    pub fn help_push_char(&mut self, ch: char) {
        if let Some(help) = self.help.as_mut() {
            help.push_char(ch);
        }
    }

    pub fn help_backspace(&mut self) {
        if let Some(help) = self.help.as_mut() {
            help.backspace();
        }
    }

    /// Clear help filter or close help. Returns `true` if help was closed.
    pub fn help_escape(&mut self) -> bool {
        if let Some(help) = self.help.as_mut() {
            if help.clear_query() {
                return false; // Filter cleared, help still open
            }
        }
        self.help = None;
        true
    }

    /// Rebuild display rows after callers directly change public ledger data.
    pub fn recompute_layout(&mut self, theme: &Theme) {
        self.last_assistant_edit = None;
        self.reindex_tool_cards();
        if !self.reasoning.is_empty() || !self.thinking_choices.is_empty() {
            let thinking_ids: HashSet<_> = self
                .entries
                .iter()
                .filter(|entry| entry.is_thinking())
                .map(|entry| entry.id.as_str())
                .collect();
            self.thinking_choices
                .retain(|id, _| thinking_ids.contains(id.as_str()));
            self.reasoning
                .retain(|id, _| thinking_ids.contains(id.as_str()));
            // Callers can have edited the source text.
            self.clear_reasoning_rows();
        }
        if !self.toggled_activity_ids.is_empty() {
            let activity_ids: HashSet<_> = self
                .entries
                .iter()
                .filter(
                    |entry| matches!(entry.kind, EntryKind::Activity { marker } if marker != '~'),
                )
                .map(|entry| entry.id.as_str())
                .collect();
            self.toggled_activity_ids.retain(|id| {
                let raw = id.strip_prefix("group:").unwrap_or(id.as_str());
                activity_ids.contains(raw)
            });
        }
        self.reflow_from(0, theme, false);
    }

    fn clear_reasoning_rows(&mut self) {
        for card in self.reasoning.values_mut() {
            card.body.clear();
        }
    }

    /// Wrap width of a tool card, excluding the two ledger gutters and the
    /// card's own one-cell padding on each side.
    fn card_width(&self) -> usize {
        let max_width = self
            .terminal_width
            .saturating_sub((LEDGER_GUTTER * 2) as u16) as usize;
        max_width.saturating_sub(2)
    }

    fn is_routine_success(entry: &LedgerEntry) -> bool {
        matches!(entry.kind, EntryKind::Activity { marker } if marker != '~')
            && crate::tool_grouping::classify_status(entry.status.as_deref())
                == crate::tool_grouping::Outcome::Ok
    }

    fn is_collapsible_activity(entry: &LedgerEntry) -> bool {
        if !Self::is_routine_success(entry) {
            return false;
        }
        let label = entry
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty());
        let body = entry.raw_text.trim();
        let body_is_label = label.is_some_and(|l| l == body);
        let has_body = !body.is_empty() && !body_is_label;
        has_body || entry.diff.as_deref().is_some_and(|diff| !diff.is_empty())
    }

    /// Whether an activity card paints its body. Failures and unknown
    /// outcomes are always expanded; only a known routine success may recede
    /// under the quiet/normal verbosity policy (or be individually toggled via
    /// click). One policy for the static and the timed card, so a live sample
    /// can never disagree with the layout.
    fn card_body_visible(&self, entry: &LedgerEntry) -> bool {
        if !Self::is_routine_success(entry) {
            return true;
        }
        let base_expanded = match self.verbosity {
            crate::prefs::Verbosity::Quiet => false,
            crate::prefs::Verbosity::Normal => self.show_activity_details,
            crate::prefs::Verbosity::Chatty => true,
        };
        base_expanded ^ self.toggled_activity_ids.contains(&entry.id)
    }

    fn invalidate_tool_card(&mut self, index: usize) {
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        if !entry.id.starts_with("activity:") {
            return;
        }
        self.timed_cards.remove(&entry.id);
        self.dirty_tools.insert(index);
        if crate::tool_grouping::classify_status(entry.status.as_deref())
            == crate::tool_grouping::Outcome::Running
        {
            self.running_tools.insert(index);
        } else {
            self.running_tools.remove(&index);
        }
    }

    /// The ledger is append-only between full layout rebuilds. Width, theme,
    /// glyph, global card visibility and direct ledger edits invalidate every
    /// sampled row, including frozen receipts.
    fn reindex_tool_cards(&mut self) {
        self.timed_cards.clear();
        self.running_tools.clear();
        self.dirty_tools.clear();
        for index in 0..self.entries.len() {
            self.invalidate_tool_card(index);
        }
    }

    pub(crate) fn projected_running_tools(&self) -> usize {
        self.running_tools.len()
    }

    /// Sample only changed activities and live clocks. Repaint on a visible
    /// change, including the loss of timing when the transport disconnects.
    /// No sample becomes ledger content or advances the new-content badge.
    pub fn sync_timed_tool_cards(
        &mut self,
        reducer: &crate::reducer::ProjectionReducer,
        theme: &Theme,
        now: std::time::Instant,
        ambient_motion: bool,
        deterministic: bool,
    ) -> bool {
        self.next_tool_change = None;
        if deterministic {
            if self.timed_cards.is_empty() {
                return false;
            }
            let changed = self.timed_cards.values().any(|card| card.rows.is_some());
            self.reindex_tool_cards();
            if changed {
                self.reflow_from(0, theme, false);
            }
            return changed;
        }
        if self.running_tools.is_empty() && self.dirty_tools.is_empty() {
            return false;
        }
        let width = self.card_width();
        let mut first_changed = None;
        for &index in self.dirty_tools.union(&self.running_tools) {
            let entry = &self.entries[index];
            let EntryKind::Activity { marker } = entry.kind else {
                continue;
            };
            if marker == '~' {
                continue;
            }
            #[cfg(test)]
            {
                self.sampled_cards += 1;
            }
            let Some(sample) = reducer.tool_card_sample(entry, now, ambient_motion) else {
                if self
                    .timed_cards
                    .remove(&entry.id)
                    .is_some_and(|card| card.rows.is_some())
                {
                    first_changed.get_or_insert(index);
                }
                continue;
            };
            if let Some(next) = sample.next_change {
                self.next_tool_change =
                    Some(self.next_tool_change.map_or(next, |old| old.min(next)));
            }
            let cached = self.timed_cards.get(&entry.id);
            if cached.is_some_and(|card| card.sample == sample) {
                continue;
            }
            #[cfg(test)]
            {
                self.built_cards += 1;
            }
            let context = crate::tool_card::CardContext {
                theme,
                glyph: self.glyph_tier,
                width,
                marker,
                expanded: self.card_body_visible(entry),
            };
            let rows = crate::tool_card::timed_card_lines(
                entry,
                &context,
                Some(std::time::Duration::from_secs(sample.seconds)),
                sample.phase,
            );
            let rows = (rows != crate::tool_card::card_lines(entry, &context)).then_some(rows);
            if cached.and_then(|card| card.rows.as_ref()) != rows.as_ref() {
                first_changed.get_or_insert(index);
            }
            self.timed_cards
                .insert(entry.id.clone(), TimedCardRows { sample, rows });
        }
        self.dirty_tools.clear();
        // Both sets are sorted, so the first changed card owns the suffix.
        if let Some(first) = first_changed {
            self.reflow_from(first, theme, false);
            true
        } else {
            false
        }
    }

    /// Entries before `first` retain their parsed/wrapped rows. Any width or
    /// palette change invalidates the whole layout, not the source ledger.
    fn reflow_from(&mut self, first: usize, theme: &Theme, content_changed: bool) {
        if content_changed {
            self.invalidate_tool_card(first);
        }
        if self.layout_batch_depth > 0 {
            self.deferred_reflow_from = Some(
                self.deferred_reflow_from
                    .map_or(first, |prev| prev.min(first)),
            );
            self.deferred_content_changed |= content_changed;
            return;
        }
        #[cfg(test)]
        {
            self.reflows += 1;
        }
        let previous_total_lines = self.total_lines;
        let was_sticky = self.sticky_scroll;
        let old_anchor = (!was_sticky)
            .then(|| {
                self.scroll_anchor
                    .clone()
                    .or_else(|| self.anchor_at(self.scroll_offset))
            })
            .flatten();
        let layout_invalidated =
            self.layout_width != self.terminal_width || self.layout_theme.as_ref() != Some(theme);
        if layout_invalidated {
            self.reindex_tool_cards();
            self.clear_reasoning_rows();
        }
        let mut first = if layout_invalidated
            || first > self.entry_line_starts.len()
            || self.entry_line_starts.len() > self.entries.len()
        {
            0
        } else {
            first.min(self.entries.len())
        };
        // If the preceding entry could be part of an ongoing quiet tool run,
        // rewind `first` to the start of that contiguous run so the group
        // is evaluated and collapsed as a whole.
        while first > 0 {
            let prev = &self.entries[first - 1];
            let prev_groupable = matches!(prev.kind, EntryKind::Activity { .. })
                && crate::tool_grouping::classify_status(prev.status.as_deref())
                    == crate::tool_grouping::Outcome::Ok
                && prev.label.as_deref().is_some_and(|label| {
                    crate::tool_grouping::is_quiet_tool_call(label, prev.diff.is_some())
                });
            if prev_groupable {
                first -= 1;
            } else {
                break;
            }
        }
        let line_start = self
            .entry_line_starts
            .get(first)
            .copied()
            .unwrap_or(self.wrapped_lines.len());
        let line_start = if first == 0 { 0 } else { line_start };
        if self.deferred_thinking.is_some_and(|index| first <= index) {
            self.deferred_thinking = None;
        }
        // Keep the live heading and complete rows in place. Otherwise even a
        // one-word update would drop and clone every span in a long card.
        let retained = self
            .entries
            .get(first)
            .filter(|entry| {
                content_changed
                    && self.live_thinking.as_ref() == Some(&entry.id)
                    && self.thinking_open(&entry.id)
            })
            .and_then(|entry| self.reasoning.get(&entry.id))
            .map(|card| card.body.sealed_rows())
            .filter(|&n| n > 0 && line_start + n < self.wrapped_lines.len())
            .map_or(0, |n| n + 1);
        let suffix = line_start + retained;
        let max_width = self
            .terminal_width
            .saturating_sub((LEDGER_GUTTER * 2) as u16) as usize;
        // Rebuild only the invalid suffix in the existing allocations. The
        // old rows must be released before a large resize builds new ones.
        let mut lines = std::mem::take(&mut self.wrapped_lines);
        let mut markers = std::mem::take(&mut self.line_markers);
        let mut rails = std::mem::take(&mut self.line_rails);
        let mut rail_inks = std::mem::take(&mut self.line_rail_inks);
        let mut click_targets = std::mem::take(&mut self.line_click_targets);
        let mut starts = std::mem::take(&mut self.entry_line_starts);
        let mut reasoning = std::mem::take(&mut self.reasoning);
        lines.truncate(suffix);
        markers.truncate(suffix);
        rails.truncate(suffix);
        rail_inks.truncate(suffix);
        click_targets.truncate(suffix);
        starts.truncate(first);
        let mut index = first;
        while index < self.entries.len() {
            let entry = &self.entries[index];
            let before = if index == first {
                line_start
            } else {
                lines.len()
            };
            // Keep one start slot per ledger entry; grouped members resolve to
            // their stable IDs even though only one summary row is painted.
            starts.push(before);
            let thinking = entry.is_thinking();
            if thinking && !entry.has_thinking_summary() {
                index += 1;
                continue;
            }
            let thinking_expanded = thinking && self.thinking_open(&entry.id);

            let groupable = !self.tool_groups_expanded
                && self.verbosity != crate::prefs::Verbosity::Chatty
                && matches!(entry.kind, EntryKind::Activity { .. })
                && crate::tool_grouping::classify_status(entry.status.as_deref())
                    == crate::tool_grouping::Outcome::Ok
                && entry.label.as_deref().is_some_and(|label| {
                    crate::tool_grouping::is_quiet_tool_call(label, entry.diff.is_some())
                });
            if groupable {
                let mut end = index + 1;
                while end < self.entries.len() {
                    let next = &self.entries[end];
                    let next_groupable = matches!(next.kind, EntryKind::Activity { .. })
                        && crate::tool_grouping::classify_status(next.status.as_deref())
                            == crate::tool_grouping::Outcome::Ok
                        && next.label.as_deref().is_some_and(|label| {
                            crate::tool_grouping::is_quiet_tool_call(label, next.diff.is_some())
                        });
                    if !next_groupable {
                        break;
                    }
                    end += 1;
                }
                if end > index + 1 {
                    let group_key = format!("group:{}", entry.id);
                    let group_expanded = self.toggled_activity_ids.contains(&group_key);
                    let members = &self.entries[index..end];
                    let summary_inputs = members
                        .iter()
                        .map(|member| {
                            let (tool, target) = crate::tool_grouping::tool_and_target(
                                member.label.as_deref().unwrap_or("tool"),
                            );
                            (tool, target)
                        })
                        .collect::<Vec<_>>();
                    let summary = crate::tool_grouping::run_summary_with_glyph(
                        &summary_inputs,
                        self.glyph_tier,
                    );
                    let tone = theme.on_surface;
                    let bg = theme.secondary_container;
                    if !group_expanded {
                        for _ in index + 1..end {
                            starts.push(before);
                        }
                        // A group summary is navigation, not an outcome claim
                        // (spec §6.3): neutral on secondary_container with the
                        // structural ▸ marker, never the success voice.
                        let marker = crate::surface::structural_glyph(self.glyph_tier, '▸', '>');
                        lines.push(RenderLine {
                            spans: vec![StyledSpan {
                                text: format!("{marker} {summary}  [Ctrl-E expand]"),
                                fg: tone,
                                bg: Some(bg),
                                bold: false,
                                italic: false,
                                underline: false,
                                strike: false,
                            }],
                            is_user: false,
                            bg: Some(bg),
                        });
                        markers.push(Some('>'));
                        rails.push(true);
                        rail_inks.push(None);
                        click_targets.push(Some(ActivityClickTarget::Group(group_key)));
                        lines.push(RenderLine {
                            spans: Vec::new(),
                            is_user: false,
                            bg: None,
                        });
                        markers.push(None);
                        rails.push(false);
                        rail_inks.push(None);
                        click_targets.push(None);
                    } else {
                        // Individually expanded via click: render a clickable
                        // ▾ header row so clicking it again collapses just this
                        // group, followed by its member cards.
                        let marker = crate::surface::structural_glyph(self.glyph_tier, '▾', 'v');
                        lines.push(RenderLine {
                            spans: vec![StyledSpan {
                                text: format!("{marker} {summary}  [click collapse]"),
                                fg: tone,
                                bg: Some(bg),
                                bold: false,
                                italic: false,
                                underline: false,
                                strike: false,
                            }],
                            is_user: false,
                            bg: Some(bg),
                        });
                        markers.push(Some('>'));
                        rails.push(true);
                        rail_inks.push(None);
                        click_targets.push(Some(ActivityClickTarget::Group(group_key)));
                        for (offset_in_group, member) in members.iter().enumerate() {
                            let member_before = lines.len();
                            if offset_in_group > 0 {
                                starts.push(member_before);
                            }
                            let member_marker = match member.kind {
                                EntryKind::Activity { marker } => marker,
                                _ => '>',
                            };
                            self.render_ledger_entry(
                                member,
                                member_marker,
                                theme,
                                max_width,
                                &mut lines,
                            );
                            let added = lines.len().saturating_sub(member_before);
                            if added > 0 {
                                markers.extend(std::iter::repeat_n(None, added));
                                rails.extend(std::iter::repeat_n(true, added));
                                let ink = member.status.as_deref().map(|status| {
                                    crate::tool_grouping::classify_status(Some(status)).tone(theme)
                                });
                                rail_inks.extend(std::iter::repeat_n(ink, added));
                                markers[member_before] = Some(member_marker);
                                click_targets.extend(std::iter::repeat_n(None, added));
                                if Self::is_collapsible_activity(member) {
                                    let target = ActivityClickTarget::Card(member.id.clone());
                                    if !self.card_body_visible(member) {
                                        for slot in
                                            &mut click_targets[member_before..member_before + added]
                                        {
                                            *slot = Some(target.clone());
                                        }
                                    } else {
                                        click_targets[member_before] = Some(target);
                                    }
                                }
                            }
                            lines.push(RenderLine {
                                spans: Vec::new(),
                                is_user: false,
                                bg: None,
                            });
                            markers.push(None);
                            rails.push(false);
                            rail_inks.push(None);
                            click_targets.push(None);
                        }
                    }
                    index = end;
                    continue;
                }
            }

            match entry.kind {
                EntryKind::Speech { is_user } => {
                    let bg = is_user.then_some(theme.primary_container);
                    if is_user {
                        lines.push(RenderLine {
                            spans: Vec::new(),
                            is_user: true,
                            bg,
                        });
                    }
                    let blocks = crate::markdown::parse_markdown(&entry.raw_text);
                    for block in blocks {
                        crate::markdown::render_markdown_block_with_glyph(
                            &block,
                            max_width,
                            theme,
                            is_user,
                            &mut lines,
                            self.glyph_tier,
                        );
                    }
                    if is_user {
                        if let Some(status) = &entry.status {
                            for text in crate::diff_view::wrap_words(status, max_width) {
                                lines.push(RenderLine {
                                    spans: vec![StyledSpan {
                                        text,
                                        fg: theme.on_primary_container,
                                        bg,
                                        bold: false,
                                        italic: true,
                                        underline: false,
                                        strike: false,
                                    }],
                                    is_user: true,
                                    bg,
                                });
                            }
                        }
                        lines.push(RenderLine {
                            spans: Vec::new(),
                            is_user: true,
                            bg,
                        });
                    }
                }
                EntryKind::Activity { .. } if thinking => {
                    // A first frame can already contain the whole thought.
                    let defer = thinking_expanded
                        && !self.sticky_scroll
                        && before >= self.scroll_offset + self.viewport_height
                        && before == lines.len()
                        && self.live_thinking.as_ref() == Some(&entry.id);
                    if defer {
                        self.deferred_thinking = Some(index);
                    }
                    self.render_thinking_card(
                        entry,
                        reasoning.entry(entry.id.clone()).or_default(),
                        (thinking_expanded && !defer).then_some(before),
                        theme,
                        max_width,
                        &mut lines,
                    );
                }
                EntryKind::Activity { marker } => {
                    self.render_ledger_entry(entry, marker, theme, max_width, &mut lines);
                }
                EntryKind::Gate => {
                    self.render_ledger_entry(entry, '?', theme, max_width, &mut lines);
                }
                EntryKind::Compact { .. } => {
                    self.render_ledger_entry(
                        entry,
                        crate::surface::structural_glyph(self.glyph_tier, '◈', '*'),
                        theme,
                        max_width,
                        &mut lines,
                    );
                }
            }
            let fresh_start = markers.len();
            let added = lines.len().saturating_sub(fresh_start);
            if added > 0 {
                markers.extend(std::iter::repeat_n(None, added));
                rails.extend(std::iter::repeat_n(false, added));
                rail_inks.extend(std::iter::repeat_n(None, added));
                click_targets.extend(std::iter::repeat_n(None, added));
                if !thinking && Self::is_collapsible_activity(entry) {
                    let target = ActivityClickTarget::Card(entry.id.clone());
                    if !self.card_body_visible(entry) {
                        for slot in &mut click_targets[before..before + added] {
                            *slot = Some(target.clone());
                        }
                    } else {
                        click_targets[before] = Some(target);
                    }
                }
                markers[before] = match entry.kind {
                    EntryKind::Speech { is_user: true } => None,
                    EntryKind::Activity { .. } if thinking => Some(if thinking_expanded {
                        crate::surface::structural_glyph(self.glyph_tier, '▾', 'v')
                    } else {
                        crate::surface::structural_glyph(self.glyph_tier, '▸', '>')
                    }),
                    EntryKind::Activity { marker } => Some(marker),
                    EntryKind::Gate => Some('?'),
                    EntryKind::Compact { .. } => {
                        Some(crate::surface::structural_glyph(self.glyph_tier, '◈', '*'))
                    }
                    EntryKind::Speech { is_user: false } => None,
                };
                if matches!(
                    entry.kind,
                    EntryKind::Activity { .. } | EntryKind::Gate | EntryKind::Compact { .. }
                ) {
                    // The rail takes the entry's outcome tone so the gutter
                    // carries the same fact as the card's status chip (§6.2):
                    // a denied call never shares the success rail's color.
                    let ink = match entry.kind {
                        // A resolved gate follows its decision: allow/answered
                        // reads success, deny/refused keeps the warning voice;
                        // only a still-open gate stays uncertain (spec §6.5).
                        EntryKind::Gate => entry.status.as_deref().map(|status| {
                            crate::tool_grouping::classify_status(Some(status)).tone(theme)
                        }),
                        EntryKind::Compact { .. } => None,
                        EntryKind::Activity { .. } if thinking => Some(theme.outline_variant),
                        EntryKind::Activity { .. } => entry.status.as_deref().map(|status| {
                            crate::tool_grouping::classify_status(Some(status)).tone(theme)
                        }),
                        _ => None,
                    };
                    for rail in &mut rails[fresh_start..] {
                        *rail = true;
                    }
                    for slot in &mut rail_inks[fresh_start..] {
                        *slot = ink;
                    }
                }
                // The user lane carries the primary spine edge (spec §6.1):
                // a filled primary_container slab with the primary rail, so
                // the operator's words are not just another gray card.
                if matches!(entry.kind, EntryKind::Speech { is_user: true }) {
                    for rail in &mut rails[before..] {
                        *rail = true;
                    }
                    for slot in &mut rail_inks[before..] {
                        *slot = Some(theme.primary);
                    }
                }
            }
            if !thinking || thinking_expanded {
                lines.push(RenderLine {
                    spans: Vec::new(),
                    is_user: false,
                    bg: None,
                });
                markers.push(None);
                rails.push(false);
                rail_inks.push(None);
                click_targets.push(None);
            }
            index += 1;
        }

        self.wrapped_lines = lines;
        self.line_markers = markers;
        self.line_rails = rails;
        self.line_rail_inks = rail_inks;
        self.line_click_targets = click_targets;
        self.entry_line_starts = starts;
        self.reasoning = reasoning;
        self.layout_width = self.terminal_width;
        if self.layout_theme.as_ref() != Some(theme) {
            self.layout_theme = Some(theme.clone());
        }
        self.finish_layout(old_anchor, line_start);
        if content_changed && !layout_invalidated && !was_sticky {
            self.pending_new_content = self
                .pending_new_content
                .saturating_add(self.total_lines.saturating_sub(previous_total_lines));
        }
    }

    fn anchor_at(&self, line: usize) -> Option<ScrollAnchor> {
        let entry_index = self
            .entry_line_starts
            .partition_point(|&start| start <= line)
            .checked_sub(1)?;
        let start = self.entry_line_starts[entry_index];
        Some(ScrollAnchor {
            entry_id: self.entries.get(entry_index)?.id.clone(),
            entry_index,
            visual_subrow: line.saturating_sub(start),
        })
    }

    fn resolve_anchor(&self, anchor: &ScrollAnchor) -> usize {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id == anchor.entry_id)
            .unwrap_or_else(|| anchor.entry_index.min(self.entries.len().saturating_sub(1)));
        if self.entries.is_empty() {
            return 0;
        }
        let start = self.entry_line_starts.get(index).copied().unwrap_or(0);
        let end = self
            .entry_line_starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.total_lines);
        start.saturating_add(
            anchor
                .visual_subrow
                .min(end.saturating_sub(start).saturating_sub(1)),
        )
    }

    fn finish_layout(&mut self, anchor: Option<ScrollAnchor>, line_start: usize) {
        self.total_lines = self.wrapped_lines.len();
        self.max_scroll_offset = self.total_lines.saturating_sub(self.viewport_height);
        if self.sticky_scroll {
            self.scroll_offset = self.max_scroll_offset;
            self.scroll_anchor = self.anchor_at(self.scroll_offset);
        } else if let Some(anchor) = anchor {
            self.scroll_offset = self.resolve_anchor(&anchor).min(self.max_scroll_offset);
            self.scroll_anchor = self.anchor_at(self.scroll_offset);
        } else {
            self.scroll_offset = self.scroll_offset.min(self.max_scroll_offset);
            self.scroll_anchor = self.anchor_at(self.scroll_offset);
        }
        self.recompute_find_hits(line_start);
    }

    /// Set the transcript find query. Matching is case-insensitive and uses
    /// only text in the already-rendered visible spans. Reasoning is not part
    /// of the conversation and is never searched.
    pub fn set_find_query(&mut self, query: &str) {
        if query.is_empty() {
            self.clear_find();
            return;
        }
        self.find_query = Some(query.to_owned());
        self.find_current = None;
        self.recompute_find_hits(0);
    }

    /// Select the next matching wrapped line, wrapping at the end.
    pub fn find_next(&mut self) -> Option<usize> {
        if self.find_hits.is_empty() {
            self.find_current = None;
            return None;
        }
        self.find_current = Some(match self.find_current {
            Some(current) => (current + 1) % self.find_hits.len(),
            None => 0,
        });
        self.focus_find_hit()
    }

    /// Select the previous matching wrapped line, wrapping at the beginning.
    pub fn find_previous(&mut self) -> Option<usize> {
        if self.find_hits.is_empty() {
            self.find_current = None;
            return None;
        }
        self.find_current = Some(match self.find_current {
            Some(0) | None => self.find_hits.len() - 1,
            Some(current) => current - 1,
        });
        self.focus_find_hit()
    }

    /// Clear the find query and all derived hit state.
    pub fn clear_find(&mut self) {
        self.find_query = None;
        self.find_hits.clear();
        self.find_current = None;
    }

    pub fn find_query(&self) -> Option<&str> {
        self.find_query.as_deref()
    }

    pub fn find_hit_count(&self) -> usize {
        self.find_hits.len()
    }

    pub fn find_current_line(&self) -> Option<usize> {
        self.find_current
            .and_then(|current| self.find_hits.get(current).copied())
    }

    fn recompute_find_hits(&mut self, line_start: usize) {
        let Some(query) = self.find_query.as_deref() else {
            self.find_hits.clear();
            self.find_current = None;
            return;
        };
        let query = query.to_lowercase();
        // The layout kept the prefix intact. Hits there still refer to the
        // same rendered text, including when a tool group reflows its tail.
        self.find_hits
            .truncate(self.find_hits.partition_point(|&line| line < line_start));
        let mut reasoning = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_thinking())
            .filter_map(|(index, _)| self.entry_rows(index))
            .filter(|rows| rows.end > line_start)
            .collect::<Vec<_>>()
            .into_iter()
            .peekable();
        self.find_hits.extend(
            self.wrapped_lines[line_start..]
                .iter()
                .enumerate()
                .filter(|(line, _)| {
                    let line = line_start + line;
                    while reasoning.next_if(|rows| rows.end <= line).is_some() {}
                    reasoning.peek().is_none_or(|rows| line < rows.start)
                })
                .filter_map(|(line, render_line)| {
                    let visible = render_line
                        .spans
                        .iter()
                        .map(|span| span.text.as_str())
                        .collect::<String>();
                    visible
                        .to_lowercase()
                        .contains(&query)
                        .then_some(line_start + line)
                }),
        );
        // Layout changes can move or remove lines, so never retain a stale
        // selection. The next navigation command starts at the first hit.
        self.find_current = None;
    }

    fn focus_find_hit(&mut self) -> Option<usize> {
        let line = self.find_current_line()?;
        self.scroll_offset = line.min(self.max_scroll_offset);
        self.sticky_scroll = false;
        self.scroll_anchor = self.anchor_at(self.scroll_offset);
        Some(line)
    }

    fn render_thinking_card(
        &self,
        entry: &LedgerEntry,
        card: &mut crate::reasoning::ReasoningCard,
        open_start: Option<usize>,
        theme: &Theme,
        max_width: usize,
        lines: &mut Vec<RenderLine>,
    ) {
        let bg = Some(theme.surface_container_low);
        let live = self.live_thinking.as_deref() == Some(entry.id.as_str());
        let heading = RenderLine {
            spans: vec![StyledSpan {
                text: card.title(live, self.show_reasoning_time, self.glyph_tier),
                fg: theme.on_surface_variant,
                bg,
                bold: false,
                italic: false,
                underline: false,
                strike: false,
            }],
            is_user: false,
            bg,
        };
        let retained = if let Some(start) = open_start.filter(|&start| start < lines.len()) {
            lines[start] = heading;
            lines.len() - start - 1
        } else {
            lines.push(heading);
            0
        };
        if open_start.is_some() {
            card.body
                .render(retained, &entry.raw_text, lines, |block, rows| {
                    let start = rows.len();
                    crate::markdown::render_markdown_block_with_glyph(
                        block,
                        max_width.saturating_sub(2),
                        theme,
                        false,
                        rows,
                        self.glyph_tier,
                    );
                    for row in &mut rows[start..] {
                        row.bg = bg;
                    }
                });
        } else {
            card.body.clear();
        }
    }

    fn render_ledger_entry(
        &self,
        entry: &LedgerEntry,
        marker: char,
        theme: &Theme,
        max_width: usize,
        lines: &mut Vec<RenderLine>,
    ) {
        // Only known successful tool outcomes may recede. Running commands,
        // failure/refusal evidence, and unknown outcomes stay expanded.
        let card_expanded = self.card_body_visible(entry);
        let show_activity_details = card_expanded;
        if matches!(entry.kind, EntryKind::Activity { marker } if marker != '~') {
            // A live card paints the rows the app sampled for this frame (the
            // in-card 2 Hz spinner and honest elapsed seconds); every other
            // card, and every stale sample, paints the static rows.
            let width = max_width.saturating_sub(2);
            if let Some(rows) = self
                .timed_cards
                .get(&entry.id)
                .and_then(|cached| cached.rows.as_ref())
            {
                lines.extend(rows.iter().cloned());
                return;
            }
            lines.extend(crate::tool_card::card_lines(
                entry,
                &crate::tool_card::CardContext {
                    theme,
                    glyph: self.glyph_tier,
                    width,
                    marker,
                    expanded: card_expanded,
                },
            ));
            return;
        }
        if matches!(entry.kind, EntryKind::Gate) {
            self.render_gate_card(entry, theme, max_width, lines);
            return;
        }
        let mut text = match entry.kind {
            EntryKind::Compact { covers, upto_n } => format!(
                "COMPACT covers:{} through:{}",
                covers.map_or_else(|| "unavailable".to_owned(), |value| value.to_string()),
                upto_n.map_or_else(|| "unavailable".to_owned(), |value| value.to_string()),
            ),
            _ if !show_activity_details => String::new(),
            _ => entry.raw_text.clone(),
        };
        if let Some(status) = &entry.status {
            if !text.is_empty() {
                text.push_str("    ");
            }
            text.push_str(status);
        }
        if marker != '?' && !matches!(entry.kind, EntryKind::Compact { .. }) {
            if let Some(omitted) = entry.output_omitted_chars {
                text.push_str("    … [");
                text.push_str(&omitted.to_string());
                text.push_str(" chars omitted; full output unavailable]");
            }
            if let Some(receipt_id) = &entry.receipt_id {
                if !text.is_empty() {
                    text.push_str("    ");
                }
                text.push_str("receipt ");
                text.push_str(receipt_id);
            }
            if let Some(diff) = &entry.diff {
                if !text.is_empty() {
                    text.push_str("    ");
                }
                text.push_str("DIFF ");
                if let (Some(additions), Some(deletions)) =
                    (entry.diff_additions, entry.diff_deletions)
                {
                    text.push_str(&format!("+{additions}/-{deletions}"));
                    if show_activity_details {
                        text.push(' ');
                    }
                }
                if show_activity_details {
                    text.push_str(diff);
                }
            }
        }
        let blocks = crate::markdown::parse_markdown(&text);
        let before = lines.len();
        for block in blocks {
            crate::markdown::render_markdown_block_with_glyph(
                &block,
                max_width.saturating_sub(2),
                theme,
                false,
                lines,
                self.glyph_tier,
            );
        }
        let surface = if marker == '?' {
            theme.surface_container_high
        } else {
            theme.surface_container_low
        };
        for line in &mut lines[before..] {
            line.bg = Some(surface);
        }
    }

    /// The transcript record of a gate (spec §6.4): the description as
    /// markdown, the preview through the one shared diff parser with the
    /// same washes the gate island uses, and the decision word on its own
    /// outcome-toned row — never appended inline to a diff row.
    fn render_gate_card(
        &self,
        entry: &LedgerEntry,
        theme: &Theme,
        max_width: usize,
        lines: &mut Vec<RenderLine>,
    ) {
        let surface = theme.surface_container_high;
        let before = lines.len();
        let (head, diff_text) = Self::split_unified_diff(&entry.raw_text);
        let head = head.trim();
        if !head.is_empty() {
            let blocks = crate::markdown::parse_markdown(head);
            for block in blocks {
                crate::markdown::render_markdown_block_with_glyph(
                    &block,
                    max_width.saturating_sub(2),
                    theme,
                    false,
                    lines,
                    self.glyph_tier,
                );
            }
        }
        if let Some(diff) = diff_text {
            let parsed = crate::diff_view::parse_unified_diff(diff);
            if !parsed.is_empty() {
                let rows = crate::diff_view::diff_rows(
                    &parsed,
                    crate::diff_view::DiffOptions {
                        width: max_width.saturating_sub(2),
                        glyph: self.glyph_tier,
                        surface,
                        file_headers: true,
                        bodies: true,
                        max_rows: None,
                    },
                    theme,
                );
                for row in rows {
                    let row_bg = row.bg.unwrap_or(surface);
                    lines.push(RenderLine {
                        spans: row.spans,
                        is_user: false,
                        bg: Some(row_bg),
                    });
                }
            }
        }
        if let Some(status) = entry.status.as_deref() {
            let tone = crate::tool_grouping::classify_status(Some(status)).tone(theme);
            lines.push(RenderLine {
                spans: vec![StyledSpan {
                    text: status.to_owned(),
                    fg: tone,
                    bg: Some(surface),
                    bold: true,
                    italic: false,
                    underline: false,
                    strike: false,
                }],
                is_user: false,
                bg: Some(surface),
            });
        }
        for line in &mut lines[before..] {
            if line.bg.is_none() {
                line.bg = Some(surface);
            }
        }
    }

    /// Split the first embedded unified diff out of a gate record: everything
    /// before it is the description, the rest parses as the diff (spec §6.4).
    /// The scan must find the diff's own first line, not just ask whether the
    /// remainder "looks like" a diff: a whole-text predicate matches as soon
    /// as any later line begins with `@@`, which swallowed the description.
    fn split_unified_diff(text: &str) -> (&str, Option<&str>) {
        let mut offset = 0usize;
        for line in text.lines() {
            if offset >= text.len() {
                break;
            }
            let starts_diff = line.starts_with("diff --git ")
                || line.starts_with("Index: ")
                || line.starts_with("--- ")
                || line.starts_with("@@ ");
            if starts_diff {
                return (&text[..offset], Some(&text[offset..]));
            }
            offset += line.len() + 1;
        }
        (text, None)
    }

    pub fn scroll_up(&mut self, delta: usize) {
        self.scroll_offset = self.scroll_offset.saturating_sub(delta);
        self.sticky_scroll = false;
        self.scroll_anchor = self.anchor_at(self.scroll_offset);
    }

    pub fn scroll_down(&mut self, delta: usize) {
        self.scroll_offset = (self.scroll_offset + delta).min(self.max_scroll_offset);
        if self.scroll_offset >= self.max_scroll_offset {
            self.sticky_scroll = true;
            self.pending_new_content = 0;
        }
        self.scroll_anchor = self.anchor_at(self.scroll_offset);
    }

    pub fn page_up(&mut self) {
        self.scroll_up(self.viewport_height.saturating_sub(2));
    }

    pub fn page_down(&mut self) {
        self.scroll_down(self.viewport_height.saturating_sub(2));
    }

    pub fn jump_home(&mut self) {
        self.scroll_offset = 0;
        self.sticky_scroll = false;
        self.scroll_anchor = self.anchor_at(self.scroll_offset);
    }

    pub fn jump_end(&mut self) {
        self.scroll_offset = self.max_scroll_offset;
        self.sticky_scroll = true;
        self.pending_new_content = 0;
        self.scroll_anchor = self.anchor_at(self.scroll_offset);
    }

    pub fn handle_scrollbar_click(&mut self, click_y: u16, _rows: u16) {
        if self.total_lines <= self.viewport_height {
            return;
        }
        let geometry = ScrollbarGeometry::with_track_start(
            self.total_lines,
            self.viewport_height,
            self.field_top(),
        );
        let click_y = click_y as usize;
        if click_y < geometry.track_start
            || click_y >= geometry.track_start.saturating_add(geometry.track_height)
        {
            return;
        }
        let rel_y = click_y - geometry.track_start;
        let thumb_top = geometry.thumb_top(self.max_scroll_offset, self.scroll_offset);
        if rel_y < thumb_top {
            self.page_up();
        } else if rel_y >= thumb_top + geometry.thumb_height {
            self.page_down();
        }
    }

    /// Return the pointer's grab offset when a left-down lands on the thumb.
    /// A track click returns `None`, retaining page-up/page-down behavior.
    pub fn scrollbar_drag_offset(&self, click_y: u16) -> Option<usize> {
        if self.total_lines <= self.viewport_height {
            return None;
        }
        let geometry = ScrollbarGeometry::with_track_start(
            self.total_lines,
            self.viewport_height,
            self.field_top(),
        );
        geometry.thumb_grab_offset(self.max_scroll_offset, self.scroll_offset, click_y)
    }

    pub fn handle_scrollbar_drag(&mut self, drag_y: u16, _rows: u16, grab_offset: usize) {
        if self.total_lines <= self.viewport_height {
            return;
        }
        let geometry = ScrollbarGeometry::with_track_start(
            self.total_lines,
            self.viewport_height,
            self.field_top(),
        );
        let Some(scroll_offset) =
            geometry.scroll_offset_for_drag(self.max_scroll_offset, drag_y, grab_offset)
        else {
            return;
        };
        self.scroll_offset = scroll_offset.min(self.max_scroll_offset);
        self.sticky_scroll = self.scroll_offset >= self.max_scroll_offset;
        self.scroll_anchor = self.anchor_at(self.scroll_offset);
    }
}

#[cfg(test)]
mod tests {
    use super::{HelpView, RenderLine, ScrollbarGeometry, ViewState, LEDGER_GUTTER};
    use crate::Theme;
    use crossterm::style::Color;
    use std::collections::HashMap;

    fn state() -> (ViewState, Theme) {
        (ViewState::new(120, 30), Theme::load())
    }

    #[test]
    fn settled_history_is_not_resampled_and_only_changed_phases_rebuild_cards() {
        use kepik_types::WireEvent;
        use serde_json::json;
        use std::time::{Duration, Instant};

        let (mut view, theme) = state();
        let mut reducer = crate::ProjectionReducer::default();
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        view.begin_layout_batch();
        for n in 0..128 {
            view.push_activity(
                format!("activity:old-{n}"),
                '>',
                "old output".repeat(32),
                "succeeded",
                &theme,
            );
        }
        for (n, id, ms) in [(1, "a", 0), (2, "b", 170)] {
            reducer.reduce_at(
                &WireEvent::live("s", n, "tool", json!({"call_id":id, "tool":"edit"})),
                &mut view,
                &theme,
                time(ms),
            );
        }
        view.end_layout_batch(&theme);
        assert_eq!(view.projected_running_tools(), 2);
        assert!(view.sync_timed_tool_cards(&reducer, &theme, time(180), true, false));
        assert_eq!(view.built_cards, 2);
        assert_eq!(view.next_tool_change, Some(time(500)));
        view.sampled_cards = 0;
        for ms in 200..500 {
            assert!(!view.sync_timed_tool_cards(&reducer, &theme, time(ms), true, false));
        }
        assert_eq!(view.sampled_cards, 600);
        assert_eq!(view.built_cards, 2, "no phase changed between samples");
        assert!(view.sync_timed_tool_cards(&reducer, &theme, time(500), true, false));
        assert_eq!(view.built_cards, 3, "only the first tool crossed a phase");
        assert_eq!(view.next_tool_change, Some(time(670)));
        for (n, id) in [(3, "b"), (4, "a")] {
            reducer.reduce_at(
                &WireEvent::live(
                    "s",
                    n,
                    "result",
                    json!({"call_id":id, "status":"succeeded","executed":true}),
                ),
                &mut view,
                &theme,
                time(810),
            );
        }
        assert_eq!(view.projected_running_tools(), 0);
        assert!(view.sync_timed_tool_cards(&reducer, &theme, time(820), true, false));
        assert_eq!(view.next_tool_change, None);
        view.sampled_cards = 0;
        assert!(!view.sync_timed_tool_cards(&reducer, &theme, time(12_000), true, false));
        assert_eq!(view.sampled_cards, 0, "idle must not walk the history");

        // A public ledger edit may move indices. A rebuild and clear must
        // never leave a stale pending index or a phantom running count.
        view.entries.remove(0);
        view.entries[0].status = Some("RuNniNg".into());
        view.recompute_layout(&theme);
        assert_eq!(view.projected_running_tools(), 1);
        view.clear_visible_transcript();
        assert_eq!(view.projected_running_tools(), 0);
        assert!(!view.sync_timed_tool_cards(&reducer, &theme, time(13_000), true, false));
    }

    /// §6.4: the transcript record of a gate keeps its description and
    /// paints the preview through the shared diff parser — never raw
    /// `---`/`+++` lines, and never the description swallowed into the diff.
    #[test]
    fn gate_card_paints_its_description_and_parses_the_preview() {
        let (mut view, theme) = state();
        view.push_gate(
            "gate-1",
            "edit notes.txt\n\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1,2 +1,2 @@\n context line\n-old line\n+new line".into(),
            "PTYALLOWED".to_string(),
            &theme,
        );
        let rows: Vec<String> = view
            .wrapped_lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .collect();
        assert!(
            rows.iter().any(|row| row == "edit notes.txt"),
            "description row missing: {rows:#?}"
        );
        assert!(
            rows.iter()
                .any(|row| row.contains("notes.txt") && row.contains("+1")),
            "parsed file header missing: {rows:#?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("--- a/")),
            "raw diff headers leaked: {rows:#?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("PTYALLOWED")),
            "decision word missing: {rows:#?}"
        );
    }

    #[test]
    fn chrome_row_budget_adds_one_row_only_on_roomy_frames() {
        let (mut view, theme) = state();
        for (rows, dock_rows) in [(30, 5), (24, 5), (23, 4), (8, 4), (30, 5)] {
            view.resize(80, rows, &theme);
            let rows = usize::from(rows);
            assert_eq!(view.status_row(), rows - 1);
            assert_eq!(view.dock_y(), rows - 1 - dock_rows);
            assert_eq!(
                view.notice_row(),
                view.dock_y().saturating_sub(super::NOTICE_ROWS)
            );
            assert_eq!(view.field_top(), 0);
            assert_eq!(view.field_end(), view.notice_row());
            assert_eq!(view.field_end() - view.field_top(), view.viewport_height);
        }
    }

    /// §6.12: every modal island counts as open for the shared predicate.
    #[test]
    fn modal_open_covers_every_island() {
        let (mut view, _theme) = state();
        assert!(!view.modal_open());
        view.help = Some(HelpView::new(""));
        assert!(view.modal_open());
        view.help = None;
        view.palette = Some(crate::palette::Palette::new());
        assert!(view.modal_open());
        view.palette = None;
        view.report_panel = Some(crate::report::ReportPanel::pending());
        assert!(view.modal_open());
        view.report_panel = None;
        view.gate_modal = Some(crate::gate_modal::GateModal::new(
            kepik_types::PendingGate {
                gate_id: "1".into(),
                session_id: "s".into(),
                kind: kepik_types::GateKind::Approval,
                description: "d".into(),
                call_id: None,
                fingerprint: None,
                preview: None,
                options: Vec::new(),
                multiple: false,
            },
        ));
        assert!(view.modal_open());
    }

    #[test]
    fn thinking_visibility_is_collapsed_by_default_and_reversible_without_losing_ledger() {
        let (mut view, theme) = state();
        view.push_turn("request".into(), true, &theme);
        view.push_activity(
            "thinking-1",
            '~',
            "bluebird summary".into(),
            "thinking",
            &theme,
        );
        view.push_turn("answer".into(), false, &theme);
        let ids = view
            .entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        let heading_row = view.entry_line_starts[1];

        assert!(!view.show_thinking);
        assert_eq!(view.entry_line_starts[2], heading_row + 1);
        assert_eq!(view.wrapped_lines[heading_row].spans.len(), 1);
        assert_eq!(
            view.wrapped_lines[heading_row].spans[0].text,
            "Reasoning summary"
        );
        assert_eq!(view.thinking_card_at_row(heading_row), Some("thinking-1"));
        assert_eq!(painted_rows_with(&view, "bluebird summary"), 0);

        view.toggle_thinking(&theme);
        assert!(view.show_thinking);
        assert_eq!(painted_rows_with(&view, "bluebird summary"), 1);
        assert_eq!(view.thinking_card_at_row(heading_row + 1), None);
        view.toggle_thinking(&theme);
        assert!(!view.show_thinking);
        assert_eq!(painted_rows_with(&view, "bluebird summary"), 0);
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect::<Vec<_>>(),
            ids
        );
        assert!(view
            .entries
            .iter()
            .any(|entry| entry.raw_text == "bluebird summary"
                && entry.status.as_deref() == Some("thinking")));
    }

    #[test]
    fn thinking_without_displayable_text_has_no_placeholder_or_hit_row() {
        let (mut view, theme) = state();
        for (id, text) in [
            ("empty", ""),
            ("blank", " \r\n\t"),
            ("invisible", "\0\u{200b}"),
        ] {
            view.push_activity(id, '~', text.into(), "thinking", &theme);
            assert!(!view.toggle_thinking_card(id, &theme));
        }
        view.toggle_thinking(&theme);
        assert_eq!(view.entries.len(), 3);
        assert_eq!(view.total_lines, 0);
        assert_eq!(view.thinking_card_at_row(0), None);

        view.push_activity("blank", '~', "bluebird".into(), "thinking", &theme);
        assert_eq!(view.thinking_card_at_row(0), Some("blank"));
        assert_eq!(view.thinking_card_at_row(1), None);
        assert_eq!(view.entries.len(), 3);
    }

    #[test]
    fn thinking_card_override_survives_live_update_and_resize_and_global_toggle_resets_it() {
        let (mut view, theme) = state();
        let first = "thinking:session-a:turn:response-a";
        let second = "thinking:session-a:turn:response-b";
        view.push_activity(first, '~', "bluebird".into(), "thinking", &theme);
        view.push_activity(second, '~', "robin".into(), "thinking", &theme);
        view.push_turn("Reasoning summary\n".repeat(40), false, &theme);
        assert_eq!(view.thinking_card_at_row(2), None);

        view.scroll_up(view.max_scroll_offset - view.entry_line_starts[1]);
        assert!(view.toggle_thinking_card(first, &theme));
        assert!(!view.show_thinking);
        assert_eq!(view.scroll_offset, view.entry_line_starts[1]);
        assert_eq!(view.pending_new_content, 0);
        assert_eq!(painted_rows_with(&view, "bluebird"), 1);
        assert_eq!(painted_rows_with(&view, "robin"), 0);

        view.push_activity(
            first,
            '~',
            "bluebird with an updated and longer summary that wraps".into(),
            "thinking",
            &theme,
        );
        view.resize(24, 16, &theme);
        view.set_glyph_tier(crate::capability::GlyphTier::Ascii, &theme);
        assert_eq!(painted_rows_with(&view, "bluebird"), 1);
        assert_eq!(view.entries.len(), 3);
        let second_row = view.entry_line_starts[1];
        assert!(second_row > 3);
        assert_eq!(view.scroll_offset, second_row);
        assert_eq!(view.thinking_card_at_row(0), Some(first));
        assert_eq!(view.thinking_card_at_row(1), None);
        assert_eq!(view.thinking_card_at_row(second_row), Some(second));

        view.toggle_thinking(&theme);
        assert_eq!(painted_rows_with(&view, "robin"), 1);
        assert!(view.toggle_thinking_card(second, &theme));
        assert_eq!(painted_rows_with(&view, "robin"), 0);
        view.toggle_thinking(&theme);
        view.toggle_thinking(&theme);
        assert_eq!(painted_rows_with(&view, "robin"), 1);
    }

    fn row_text(line: &RenderLine) -> String {
        line.spans.iter().map(|span| span.text.as_str()).collect()
    }

    fn painted_rows_with(view: &ViewState, text: &str) -> usize {
        view.wrapped_lines
            .iter()
            .filter(|line| row_text(line).contains(text))
            .count()
    }

    fn reason(view: &mut ViewState, response: &str, text: &str, elapsed_ms: u64, theme: &Theme) {
        view.apply_reasoning(
            crate::reasoning::ReasoningDelta {
                id: format!("thinking:s:t:{response}"),
                response_id: response,
                text,
                raw: true,
                elapsed_ms: Some(elapsed_ms),
            },
            false,
            theme,
        );
    }

    #[test]
    fn automatic_reasoning_is_open_while_it_arrives_and_folds_when_it_is_over() {
        use crate::prefs::ReasoningView;
        let (mut view, theme) = state();
        view.set_reasoning_view(ReasoningView::Auto, &theme);
        reason(&mut view, "r1", "bluebird", 400, &theme);
        assert_eq!(row_text(&view.wrapped_lines[0]), "Reasoning");
        assert_eq!(view.line_markers[0], Some('▾'));
        reason(&mut view, "r1", " song", 12_400, &theme);
        assert_eq!(painted_rows_with(&view, "bluebird song"), 1);

        view.finish_thinking(&theme);
        assert_eq!(row_text(&view.wrapped_lines[0]), "Reasoned for 12 s");
        assert_eq!(view.line_markers[0], Some('▸'));
        assert_eq!(view.total_lines, 1);

        // A second request folds the first card by itself.
        reason(&mut view, "r2", "robin", 0, &theme);
        reason(&mut view, "r3", "wren", 0, &theme);
        assert_eq!(painted_rows_with(&view, "robin"), 0);
        assert_eq!(painted_rows_with(&view, "wren"), 1);

        for (mode, rows) in [(ReasoningView::Open, 3), (ReasoningView::Folded, 0)] {
            view.set_reasoning_view(mode, &theme);
            assert_eq!(view.reasoning_view(), mode);
            let shown = ["bluebird", "robin", "wren"].map(|text| painted_rows_with(&view, text));
            assert_eq!(shown.iter().sum::<usize>(), rows, "{mode:?}");
        }
    }

    #[test]
    fn a_choice_on_one_card_wins_over_every_default() {
        use crate::prefs::ReasoningView;
        let (mut view, theme) = state();
        view.set_reasoning_view(ReasoningView::Auto, &theme);
        reason(&mut view, "r1", "bluebird", 0, &theme);
        reason(&mut view, "r2", "robin", 0, &theme);
        // Folded by hand while it is still arriving.
        assert!(view.toggle_thinking_card("thinking:s:t:r2", &theme));
        assert_eq!(view.take_thinking_choice(), Some(("r2".into(), false)));
        assert_eq!(view.take_thinking_choice(), None);
        reason(&mut view, "r2", " again", 0, &theme);
        assert_eq!(painted_rows_with(&view, "robin"), 0);
        assert!(view.toggle_thinking_card("thinking:s:t:r1", &theme));
        view.finish_thinking(&theme);
        for mode in [
            ReasoningView::Open,
            ReasoningView::Folded,
            ReasoningView::Auto,
        ] {
            view.set_reasoning_view(mode, &theme);
            assert_eq!(painted_rows_with(&view, "bluebird"), 1, "{mode:?}");
            assert_eq!(painted_rows_with(&view, "robin"), 0, "{mode:?}");
        }
    }

    #[test]
    fn restored_choices_apply_to_present_and_later_cards_of_the_same_response() {
        let (mut view, theme) = state();
        reason(&mut view, "r1", "bluebird", 0, &theme);
        reason(&mut view, "r2", "robin", 0, &theme);
        let choices = HashMap::from([("r1".to_owned(), true), ("r3".to_owned(), true)]);
        view.restore_thinking_choices(choices, &theme);
        reason(&mut view, "r3", "wren", 0, &theme);
        reason(&mut view, "r4", "finch", 0, &theme);
        let shown =
            ["bluebird", "robin", "wren", "finch"].map(|text| painted_rows_with(&view, text));
        assert_eq!(shown, [1, 0, 1, 0]);
        assert_eq!(
            view.take_thinking_choice(),
            None,
            "restoring is not a choice"
        );
    }

    #[test]
    fn many_reasoning_deltas_cost_one_layout_and_a_folded_card_costs_none() {
        use crate::prefs::ReasoningView;
        let (mut view, theme) = state();
        view.set_reasoning_view(ReasoningView::Auto, &theme);
        reason(&mut view, "r1", "start", 0, &theme);
        let before = view.reflows;
        view.begin_layout_batch();
        for _ in 0..500 {
            reason(&mut view, "r1", " word", 0, &theme);
        }
        view.end_layout_batch(&theme);
        assert_eq!(view.reflows, before + 1);
        assert_eq!(view.entries[0].raw_text.len(), 5 + 500 * 5);

        assert!(view.toggle_thinking_card("thinking:s:t:r1", &theme));
        let (before, cost) = (view.reflows, parsed(&view, "r1"));
        for _ in 0..500 {
            reason(&mut view, "r1", " word", 0, &theme);
        }
        assert_eq!(view.reflows, before);
        view.recompute_layout(&theme);
        assert_eq!(parsed(&view, "r1"), cost);
    }

    fn parsed(view: &ViewState, response: &str) -> usize {
        view.reasoning[&format!("thinking:s:t:{response}")]
            .body
            .parsed_bytes
    }

    #[test]
    fn even_a_large_first_reasoning_frame_below_the_viewport_defers_parsing() {
        let (mut view, theme) = state();
        view.set_reasoning_view(crate::prefs::ReasoningView::Auto, &theme);
        view.push_turn("older line\n".repeat(60), false, &theme);
        view.jump_home();
        let body = "A thought with **emphasis**.\n\n".repeat(8000);
        reason(&mut view, "r1", &body, 0, &theme);
        assert_eq!(parsed(&view, "r1"), 0);
        assert!(!view.show_pending_reasoning(&theme));
        assert_eq!(view.scroll_offset, 0);
        view.jump_end();
        assert!(view.show_pending_reasoning(&theme));
        assert!(parsed(&view, "r1") >= body.len());
        assert_eq!(painted_rows_with(&view, "emphasis"), 8000);
        assert_eq!(view.scroll_offset, view.max_scroll_offset);
    }

    #[test]
    fn reasoning_below_the_viewport_waits_until_the_reader_returns() {
        let (mut view, theme) = state();
        view.set_reasoning_view(crate::prefs::ReasoningView::Auto, &theme);
        view.push_turn("older line\n".repeat(60), false, &theme);
        reason(&mut view, "r1", "start", 0, &theme);
        view.jump_home();
        let before = (view.reflows, parsed(&view, "r1"));
        for _ in 0..500 {
            reason(&mut view, "r1", " more", 0, &theme);
            assert!(!view.show_pending_reasoning(&theme));
        }
        assert_eq!((view.reflows, parsed(&view, "r1")), before);
        assert!(view.entries.last().unwrap().raw_text.ends_with(" more"));
        view.jump_end();
        assert!(view.show_pending_reasoning(&theme));
        assert_eq!(view.reflows, before.0 + 1);
        assert!(painted_rows_with(&view, "more") > 1);
        assert_eq!(view.scroll_offset, view.max_scroll_offset);
    }

    #[test]
    fn a_delta_on_long_reasoning_parses_only_the_tail_and_paints_the_same_rows() {
        use crate::prefs::ReasoningView;
        let (mut view, theme) = state();
        view.set_reasoning_view(ReasoningView::Open, &theme);
        let part = "A thought with *stress* and `code`.\n\n- one\n- two\n\n```rust\nlet a = 1;\n\nlet b = 2;\n```\n\n";
        let long = part.repeat(200 * 1024 / part.len() + 1);
        reason(&mut view, "r1", &long, 0, &theme);
        let sealed = view.wrapped_lines[1].spans.as_ptr();
        assert!(!view.wrapped_lines[1].spans.is_empty());
        for delta in [
            "Last",
            " words",
            ".\n\n",
            "| a | b |\n",
            "|---|---|\n| 1 | 2 |",
        ] {
            let before = parsed(&view, "r1");
            reason(&mut view, "r1", delta, 0, &theme);
            assert_eq!(
                view.wrapped_lines[1].spans.as_ptr(),
                sealed,
                "recloned a sealed row"
            );
            assert_eq!(view.line_markers.len(), view.wrapped_lines.len());
            let cost = parsed(&view, "r1") - before;
            assert!(cost < 200, "{cost} bytes parsed for {delta:?}");
        }
        let grown = view.wrapped_lines.iter().map(row_text).collect::<Vec<_>>();
        view.recompute_layout(&theme);
        assert!(parsed(&view, "r1") > 2 * long.len());
        let whole = view.wrapped_lines.iter().map(row_text).collect::<Vec<_>>();
        assert!(grown == whole && whole.len() > 5000);

        // A new width, palette or glyph set must not reuse old rows.
        view.resize(40, 24, &theme);
        let narrow = |line: &RenderLine| {
            unicode_width::UnicodeWidthStr::width(row_text(line).as_str()) <= 40 - 2 * LEDGER_GUTTER
        };
        assert!(view.wrapped_lines.iter().all(narrow));
        view.set_glyph_tier(crate::capability::GlyphTier::Ascii, &theme);
        assert_eq!(painted_rows_with(&view, "│"), 0);
    }

    #[test]
    fn a_long_code_block_without_an_end_stays_cheap_and_reads_as_one_block() {
        let (mut view, theme) = state();
        view.set_reasoning_view(crate::prefs::ReasoningView::Open, &theme);
        let code: String = (0..16_000).map(|n| format!("let a{n} = {n};\n")).collect();
        reason(&mut view, "r1", &format!("```rust\n{code}"), 0, &theme);
        for delta in ["let last", " = 1;\n", "```\n\n", "**After** the code."] {
            let before = parsed(&view, "r1");
            reason(&mut view, "r1", delta, 0, &theme);
            let cost = parsed(&view, "r1") - before;
            assert!(cost < 17 * 1024, "{cost} bytes parsed for {delta:?}");
        }
        let rows = view.wrapped_lines.iter().map(row_text).collect::<Vec<_>>();
        assert_eq!(
            rows.iter().filter(|row| row.contains("let a")).count(),
            16_000
        );
        assert_eq!(rows.iter().filter(|row| row.contains("rust")).count(), 1);
        assert!(!rows.iter().any(|row| row.contains("```")));
        let first = rows.iter().position(|row| row.contains("let a0 ")).unwrap();
        assert!(rows[first + 15_999].contains("let a15999 "), "a gap");
        assert!(rows[first + 16_000].contains("let last = 1;"));
        let after = &rows[first + 16_001..];
        assert!(after.iter().any(|row| row.contains("After the code.")));
    }

    #[test]
    fn a_long_fence_in_a_list_resumes_with_its_indent() {
        let (mut view, theme) = state();
        view.set_reasoning_view(crate::prefs::ReasoningView::Open, &theme);
        let code = "    fn work() {\r\n      nested();\r\n    }\r\n".repeat(900);
        let start = format!("1. Example\r\n\r\n    ```rust\r\n{code}");
        reason(&mut view, "r1", &start, 0, &theme);
        for delta in [
            "    fn last()",
            " {\n      end();\n    }\n",
            "    ``",
            "`\n\n2. Next\n",
        ] {
            let before = parsed(&view, "r1");
            reason(&mut view, "r1", delta, 0, &theme);
            assert!(parsed(&view, "r1") - before < 200, "reparsed the list");
        }
        let rows = view.wrapped_lines.iter().map(row_text).collect::<Vec<_>>();
        let indent = |word: &str| rows.iter().find_map(|row| row.find(word)).unwrap();
        assert_eq!(indent("fn work"), indent("fn last"));
        assert_eq!(indent("fn work") + 2, indent("end();"));
        assert_eq!(
            rows.iter().filter(|row| row.contains("nested();")).count(),
            900
        );
        assert_eq!(rows.iter().filter(|row| row.contains("rust")).count(), 1);
        assert!(!rows.iter().any(|row| row.contains("```")));
        assert!(rows.iter().any(|row| row.contains("2. Next")));
        view.recompute_layout(&theme);
        assert!(view.wrapped_lines.iter().map(row_text).eq(rows));
    }

    #[test]
    fn a_reader_who_scrolled_up_is_not_moved_when_reasoning_folds() {
        use crate::prefs::ReasoningView;
        let (mut view, theme) = state();
        view.set_reasoning_view(ReasoningView::Auto, &theme);
        view.push_turn("older line\n".repeat(60), false, &theme);
        let body = |from: usize| {
            (from..from + 60)
                .map(|n| format!("thought {n}\n"))
                .collect::<String>()
        };
        reason(&mut view, "r1", &body(0), 0, &theme);
        // Reading the reasoning itself: it stays, on the same row.
        view.scroll_up(10);
        let top = row_text(&view.wrapped_lines[view.scroll_offset]);
        assert!(top.starts_with("thought"), "{top}");
        reason(&mut view, "r1", &body(60), 0, &theme);
        assert_eq!(row_text(&view.wrapped_lines[view.scroll_offset]), top);
        view.finish_thinking(&theme);
        view.push_turn("answer".into(), false, &theme);
        assert_eq!(row_text(&view.wrapped_lines[view.scroll_offset]), top);
        assert_eq!(view.take_thinking_choice(), None, "not a choice to save");

        // Reading something older: the card folds below, the reader stays.
        reason(&mut view, "r2", &body(0), 0, &theme);
        view.scroll_up(view.scroll_offset);
        let top = view.scroll_offset;
        view.finish_thinking(&theme);
        assert_eq!(view.scroll_offset, top);
        assert!(!view.thinking_open("thinking:s:t:r2"));

        // Following the newest text keeps working across a fold.
        view.jump_end();
        reason(&mut view, "r3", &body(0), 0, &theme);
        view.finish_thinking(&theme);
        assert!(view.sticky_scroll);
        assert_eq!(view.scroll_offset, view.max_scroll_offset);
    }

    #[test]
    fn reasoning_is_never_a_find_result_but_the_text_around_it_is() {
        let (mut view, theme) = state();
        view.push_turn("bluebird before".into(), false, &theme);
        reason(
            &mut view,
            "r1",
            "bluebird secret\n\nbluebird again",
            0,
            &theme,
        );
        view.push_turn("bluebird after".into(), false, &theme);
        view.toggle_thinking(&theme);
        assert_eq!(painted_rows_with(&view, "bluebird"), 4);
        view.set_find_query("bluebird");
        assert_eq!(view.find_hit_count(), 2);
        // An incremental layout keeps the same rule.
        reason(&mut view, "r2", "bluebird third", 0, &theme);
        view.push_turn("bluebird last".into(), false, &theme);
        assert_eq!(view.find_hit_count(), 3);
        view.set_find_query("reason");
        assert_eq!(view.find_hit_count(), 0);
    }

    #[test]
    fn the_nearest_card_is_the_lowest_on_screen_then_the_closest_one() {
        let (mut view, theme) = state();
        assert_eq!(view.nearest_thinking_card(), None);
        reason(&mut view, "r1", "one", 0, &theme);
        reason(&mut view, "r2", "two", 0, &theme);
        assert_eq!(view.nearest_thinking_card(), Some("thinking:s:t:r2"));
        view.push_turn("line\n".repeat(80), false, &theme);
        assert_eq!(view.nearest_thinking_card(), Some("thinking:s:t:r2"));
        reason(&mut view, "r3", "three", 0, &theme);
        assert_eq!(view.nearest_thinking_card(), Some("thinking:s:t:r3"));
        view.scroll_up(view.scroll_offset - 10);
        assert_eq!(view.nearest_thinking_card(), Some("thinking:s:t:r2"));
    }

    #[test]
    fn deterministic_captures_never_show_reasoning_time() {
        let (mut view, theme) = state();
        reason(&mut view, "r1", "one", 12_000, &theme);
        view.finish_thinking(&theme);
        assert_eq!(row_text(&view.wrapped_lines[0]), "Reasoned for 12 s");
        view.set_reasoning_time(false, &theme);
        assert_eq!(row_text(&view.wrapped_lines[0]), "Reasoned");
        let before = view.wrapped_lines.iter().map(row_text).collect::<Vec<_>>();
        reason(&mut view, "r1", "", 45_000, &theme);
        view.finish_thinking(&theme);
        let after = view.wrapped_lines.iter().map(row_text).collect::<Vec<_>>();
        assert_eq!(before, after);
    }

    #[test]
    fn thinking_card_override_does_not_outlive_local_transcript() {
        let (mut view, theme) = state();
        let id = "thinking:session-a:turn:response";
        view.push_activity(id, '~', "bluebird".into(), "thinking", &theme);
        assert!(view.toggle_thinking_card(id, &theme));
        view.entries.clear();
        view.recompute_layout(&theme);
        assert!(!view.toggle_thinking_card(id, &theme));
        view.push_activity(id, '~', "bluebird".into(), "thinking", &theme);
        assert_eq!(view.total_lines, 1);

        assert!(view.toggle_thinking_card(id, &theme));
        view.clear_visible_transcript();
        assert_eq!(view.thinking_card_at_row(0), None);
        view.push_activity(id, '~', "bluebird".into(), "thinking", &theme);
        assert_eq!(view.total_lines, 1);
    }

    #[test]
    fn non_thinking_activity_rows_remain_visible_when_thinking_is_collapsed() {
        let (mut view, theme) = state();
        view.push_activity(
            "thinking-1",
            '~',
            "bluebird summary".into(),
            "thinking",
            &theme,
        );
        view.push_activity("tool-1", '•', "tool result".into(), "complete", &theme);
        let visible = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(!visible.contains("bluebird summary"));
        assert!(visible.contains("complete"));
        view.toggle_activity_details(&theme);
        let expanded = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(!expanded.contains("bluebird summary"));
        assert!(expanded.contains("tool result"));
    }

    #[test]
    fn activity_details_default_to_collapsed_and_toggle_reversibly_without_losing_ledger() {
        let (mut view, theme) = state();
        view.push_activity_with_projection(
            "tool-1",
            '•',
            "raw tool body".into(),
            "succeeded",
            Some("receipt-1".into()),
            Some("+++ a/file\n+added\n-removed".into()),
            None,
            &theme,
        );
        let snapshot = view
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.id.clone(),
                    entry.raw_text.clone(),
                    entry.status.clone(),
                    entry.receipt_id.clone(),
                    entry.diff.clone(),
                    entry.diff_additions,
                    entry.diff_deletions,
                )
            })
            .collect::<Vec<_>>();
        let rendered = |view: &ViewState| {
            view.wrapped_lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .map(|span| span.text.as_str())
                .collect::<String>()
        };

        let collapsed = rendered(&view);
        assert!(!view.show_activity_details);
        assert!(!collapsed.contains("raw tool body"));
        assert!(collapsed.contains("succeeded"));
        assert!(collapsed.contains("receipt receipt-1"));
        assert!(collapsed.contains("+1 -1"));
        assert!(!collapsed.contains("added"));
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| {
                    (
                        entry.id.clone(),
                        entry.raw_text.clone(),
                        entry.status.clone(),
                        entry.receipt_id.clone(),
                        entry.diff.clone(),
                        entry.diff_additions,
                        entry.diff_deletions,
                    )
                })
                .collect::<Vec<_>>(),
            snapshot
        );

        view.toggle_activity_details(&theme);
        assert!(view.show_activity_details);
        assert!(rendered(&view).contains("raw tool body"));
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect::<Vec<_>>(),
            snapshot
                .iter()
                .map(|entry| entry.0.clone())
                .collect::<Vec<_>>()
        );

        view.toggle_activity_details(&theme);
        assert!(!view.show_activity_details);
        assert!(!rendered(&view).contains("raw tool body"));
    }

    #[test]
    fn verbosity_quiet_collapses_routine_success_while_failures_stay_expanded() {
        let (mut view, theme) = state();
        view.push_activity(
            "tool-ok",
            '•',
            "successful tool output".into(),
            "succeeded",
            &theme,
        );
        view.push_activity(
            "tool-fail",
            '•',
            "failed error traceback".into(),
            "failed",
            &theme,
        );

        let rendered = |v: &ViewState| {
            v.wrapped_lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .map(|span| span.text.as_str())
                .collect::<String>()
        };

        // Normal verbosity (default): routine success starts collapsed; failure stays expanded
        assert_eq!(view.verbosity, crate::prefs::Verbosity::Normal);
        assert!(!view.show_activity_details);
        assert!(!rendered(&view).contains("successful tool output"));
        assert!(rendered(&view).contains("failed error traceback"));

        // Turning details on expands routine success in Normal verbosity
        view.toggle_activity_details(&theme);
        assert!(rendered(&view).contains("successful tool output"));
        assert!(rendered(&view).contains("failed error traceback"));

        // Quiet verbosity: routine success is collapsed, but failure stays expanded
        view.set_verbosity(crate::prefs::Verbosity::Quiet, &theme);
        assert_eq!(view.verbosity, crate::prefs::Verbosity::Quiet);
        assert!(!rendered(&view).contains("successful tool output"));
        assert!(rendered(&view).contains("failed error traceback"));

        // Chatty verbosity: everything is expanded
        view.set_verbosity(crate::prefs::Verbosity::Chatty, &theme);
        assert_eq!(view.verbosity, crate::prefs::Verbosity::Chatty);
        assert!(rendered(&view).contains("successful tool output"));
        assert!(rendered(&view).contains("failed error traceback"));
    }

    #[test]
    fn quiet_tool_grouping_collapses_consecutive_tools_and_expands_reversibly() {
        let (mut view, theme) = state();
        view.push_activity("tool-1", '>', "read src/lib.rs".into(), "running", &theme);
        view.update_activity("tool-1", "succeeded", &theme);
        view.push_activity("tool-2", '>', "read src/main.rs".into(), "running", &theme);
        view.update_activity("tool-2", "succeeded", &theme);

        let rendered = |v: &ViewState| {
            v.wrapped_lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .map(|span| span.text.as_str())
                .collect::<String>()
        };

        // By default (Normal verbosity), consecutive quiet tools collapse into a single summary line:
        let collapsed = rendered(&view);
        assert!(collapsed.contains("Explored 2 reads"));
        assert!(collapsed.contains("Ctrl-E expand"));

        // Toggle details (Ctrl-E) expands them into individual tool entries:
        view.toggle_activity_details(&theme);
        let expanded = rendered(&view);
        assert!(!expanded.contains("Explored 2 reads"));
        assert!(expanded.contains("Read src/lib.rs"));
        assert!(expanded.contains("Read src/main.rs"));

        // Toggle details again collapses them back:
        view.toggle_activity_details(&theme);
        let re_collapsed = rendered(&view);
        assert!(re_collapsed.contains("Explored 2 reads"));

        // Chatty verbosity disables grouping entirely:
        view.set_verbosity(crate::prefs::Verbosity::Chatty, &theme);
        let chatty = rendered(&view);
        assert!(!chatty.contains("Explored 2 reads"));
        assert!(chatty.contains("Read src/lib.rs"));
        assert!(chatty.contains("Read src/main.rs"));
    }

    #[test]
    fn context_observation_percent_label_high_precision_and_exact_integers() {
        let obs = |input_tokens: u64, context_window: Option<u64>| super::ContextObservation {
            input_tokens,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
            output_tokens: None,
            context_window,
        };
        assert_eq!(obs(100, None).percent_label(), "?");
        assert_eq!(obs(100, Some(0)).percent_label(), "?");
        assert_eq!(obs(0, Some(1_000_000)).percent_label(), "0%");
        assert_eq!(obs(1, Some(1_000_000)).percent_label(), "0.001%");
        assert_eq!(obs(40, Some(1_000_000)).percent_label(), "0.004%");
        assert_eq!(obs(1_400, Some(1_000_000)).percent_label(), "0.14%");
        assert_eq!(obs(23_500, Some(1_000_000)).percent_label(), "2.35%");
        assert_eq!(obs(125_000, Some(1_000_000)).percent_label(), "12.5%");
        assert_eq!(obs(100, Some(200)).percent_label(), "50%");
        assert_eq!(obs(200, Some(200)).percent_label(), "100%");
    }

    #[test]
    fn unified_ctrl_e_toggles_single_cards_and_quiet_groups_together_and_clears_overrides() {
        let (mut view, theme) = state();
        view.push_activity(
            "activity:m1",
            '>',
            "mcp_search docs".into(),
            "running",
            &theme,
        );
        assert!(view.update_activity_result_with_receipt(
            "m1",
            "{\"results\": [\"secret-json-payload\"]}",
            "succeeded",
            None,
            &theme,
        ));
        view.push_activity("activity:q1", '>', "list_dir src".into(), "running", &theme);
        assert!(view.update_activity_result_with_receipt(
            "q1",
            "a.rs\nb.rs",
            "succeeded",
            None,
            &theme
        ));
        view.push_activity(
            "activity:q2",
            '>',
            "read src/a.rs".into(),
            "running",
            &theme,
        );
        assert!(view.update_activity_result_with_receipt(
            "q2",
            "fn a() {}",
            "succeeded",
            None,
            &theme
        ));
        view.push_activity(
            "activity:q3",
            '>',
            "read src/b.rs".into(),
            "running",
            &theme,
        );
        assert!(view.update_activity_result_with_receipt(
            "q3",
            "fn b() {}",
            "succeeded",
            None,
            &theme
        ));

        let rendered = |v: &ViewState| {
            v.wrapped_lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .map(|span| span.text.as_str())
                .collect::<String>()
        };

        // Default (details OFF): BOTH standalone routine card and quiet group start collapsed.
        let initial = rendered(&view);
        assert!(!view.show_activity_details);
        assert!(!view.tool_groups_expanded);
        assert!(!initial.contains("secret-json-payload"));
        assert!(initial.contains("Explored 1 list · 2 reads"));

        // Per-card click expands ONLY mcp_search; quiet group stays collapsed.
        let card_target = super::ActivityClickTarget::Card("activity:m1".into());
        assert!(view.toggle_activity_target(&card_target, &theme));
        let card_only = rendered(&view);
        assert!(card_only.contains("secret-json-payload"));
        assert!(card_only.contains("Explored 1 list · 2 reads"));

        // Global Ctrl-E expands BOTH standalone cards and quiet groups, clearing overrides.
        view.toggle_activity_details(&theme);
        assert!(view.show_activity_details);
        assert!(view.tool_groups_expanded);
        let all_expanded = rendered(&view);
        assert!(all_expanded.contains("secret-json-payload"));
        assert!(!all_expanded.contains("Explored 1 list · 2 reads"));
        assert!(all_expanded.contains("fn a() {}"));
        assert!(all_expanded.contains("fn b() {}"));

        // Global Ctrl-E again collapses BOTH standalone cards and quiet groups together.
        view.toggle_activity_details(&theme);
        assert!(!view.show_activity_details);
        assert!(!view.tool_groups_expanded);
        let all_collapsed = rendered(&view);
        assert!(!all_collapsed.contains("secret-json-payload"));
        assert!(all_collapsed.contains("Explored 1 list · 2 reads"));
        assert!(!all_collapsed.contains("fn a() {}"));
    }

    #[test]
    fn find_matches_visible_user_assistant_and_tool_text_case_insensitively() {
        let (mut view, theme) = state();
        view.push_turn("User Needle".into(), true, &theme);
        view.push_turn("assistant NEEDLE".into(), false, &theme);
        view.push_activity("tool-1", '•', "tool needle".into(), "complete", &theme);
        view.toggle_activity_details(&theme);

        view.set_find_query("nEeDlE");
        assert_eq!(view.find_query(), Some("nEeDlE"));
        assert_eq!(view.find_hit_count(), 3);
        assert_eq!(view.find_current_line(), None);
    }

    #[test]
    fn find_selects_a_word_moved_to_the_next_row() {
        let (mut view, theme) = state();
        for width in [80, 120, 200] {
            view.resize(width, 24, &theme);
            let prefix = "a".repeat(match width {
                80 => 68,
                120 => 108,
                _ => 106,
            });
            view.clear_visible_transcript();
            view.push_turn(format!("{prefix} conversation suivante"), false, &theme);
            view.set_find_query("conversation");
            let line = view.find_next().unwrap();
            assert_eq!(view.find_current_line(), Some(line));
            let visible: String = view.wrapped_lines[line]
                .spans
                .iter()
                .map(|s| s.text.as_str())
                .collect();
            assert_eq!(visible.trim(), "conversation suivante");
        }
    }

    #[test]
    fn incremental_find_matches_fresh_search_after_replacement_and_reflow() {
        let (mut view, theme) = state();
        view.push_turn("Needle in the first answer".into(), false, &theme);
        view.push_turn("needle".into(), false, &theme);
        view.set_find_query("NEEDLE");
        assert_eq!(view.find_hit_count(), 2);
        view.find_next();
        view.replace_last_assistant("gone".into(), &theme);
        assert_eq!(view.find_current_line(), None);
        assert_eq!(view.find_hit_count(), 1);
        view.replace_last_assistant("needle repeated\nneedle".into(), &theme);
        for width in [view.terminal_width, 18, 83] {
            view.resize(width, 10, &theme);
            let incremental = view.find_hits.clone();
            view.set_find_query("first");
            assert_eq!(view.find_hit_count(), 1);
            view.set_find_query("needle");
            assert_eq!(view.find_hits, incremental);
        }
    }

    #[test]
    fn suffix_reflow_keeps_absolute_row_positions_and_parallel_metadata() {
        let (mut view, theme) = state();
        view.push_turn("A long question. ".repeat(30), true, &theme);
        view.push_activity("step", '>', "result".into(), "succeeded", &theme);
        view.push_turn("answer".into(), false, &theme);
        for width in [120, 26, 160, 70] {
            view.resize(width, 10, &theme);
            for answer in ["abc\n\n**bold** and 界", "short", ""] {
                view.replace_last_assistant(answer.into(), &theme);
                let starts = view.entry_line_starts.clone();
                let lines = view.wrapped_lines.clone();
                let rails = view.line_rails.clone();
                let inks = view.line_rail_inks.clone();
                let markers = view.line_markers.clone();
                let targets = view.line_click_targets.clone();
                assert_eq!(starts.len(), 3);
                assert!(starts[2] > starts[1]);
                assert_eq!(targets.len(), lines.len());
                view.recompute_layout(&theme);
                assert_eq!(starts, view.entry_line_starts);
                assert!(lines == view.wrapped_lines);
                assert_eq!(rails, view.line_rails);
                assert_eq!(inks, view.line_rail_inks);
                assert_eq!(markers, view.line_markers);
                assert_eq!(targets, view.line_click_targets);
            }
        }
    }

    #[test]
    fn streamed_edits_keep_the_same_speech_across_tool_rows_and_ledger_changes() {
        let (mut view, theme) = state();
        view.push_turn_with_id("a", "user".into(), true, &theme);
        view.push_activity("tool", '>', "activity".into(), "ok", &theme);
        view.push_turn_with_id("a", "first".into(), false, &theme);
        assert!(view.replace_speech_by_id("a", "first+".into(), &theme));
        view.push_turn_with_id("a", "duplicate".into(), false, &theme);
        view.push_turn_with_id("b", "later".into(), false, &theme);
        assert!(view.replace_speech_by_id("a", "first++".into(), &theme));
        assert_eq!(view.last_assistant_edit, Some((2, 1)));
        assert_eq!(view.turns[1].text, "first++");
        assert_eq!(view.turns[2].text, "duplicate");
        assert!(!view.replace_speech_by_id("missing", "no".into(), &theme));
        assert!(view.replace_speech_by_id("b", "last".into(), &theme));
        assert_eq!(view.turns[3].text, "last");
        view.entries.remove(1);
        view.recompute_layout(&theme);
        assert_eq!(view.last_assistant_edit, None);
        assert!(view.replace_speech_by_id("a", "edited".into(), &theme));
        assert_eq!(view.entries[1].raw_text, "edited");
        assert_eq!(view.turns[1].text, "edited");
        view.clear_visible_transcript();
        assert_eq!(view.last_assistant_edit, None);
        assert!(!view.replace_speech_by_id("a", "old".into(), &theme));
    }

    #[test]
    fn anchor_chooses_last_entry_sharing_a_start_line() {
        let (mut view, theme) = state();
        for n in 0..4 {
            view.push_turn(format!("row {n}"), false, &theme);
        }
        view.entry_line_starts = vec![0, 3, 3, 7];
        assert_eq!(view.anchor_at(3).unwrap().entry_index, 2);
    }

    #[test]
    fn find_no_hits_and_clear() {
        let (mut view, theme) = state();
        view.push_turn("visible text".into(), false, &theme);
        view.set_find_query("missing");
        assert_eq!(view.find_hit_count(), 0);
        assert_eq!(view.find_next(), None);
        assert_eq!(view.find_previous(), None);

        view.set_find_query("visible");
        assert_eq!(view.find_hit_count(), 1);
        view.clear_find();
        assert_eq!(view.find_query(), None);
        assert_eq!(view.find_hit_count(), 0);
        assert_eq!(view.find_current_line(), None);
    }

    #[test]
    fn find_next_and_previous_wrap_and_focus_the_line() {
        let (mut view, theme) = state();
        view.push_turn("needle one".into(), false, &theme);
        view.push_turn("needle two".into(), false, &theme);
        view.push_turn("needle three".into(), false, &theme);
        view.set_find_query("needle");
        let hits = view.find_hits.clone();
        assert_eq!(hits.len(), 3);
        assert_eq!(view.find_current_line(), None);

        assert_eq!(view.find_next(), Some(hits[0]));
        assert_eq!(view.find_current_line(), Some(hits[0]));
        assert!(!view.sticky_scroll);
        assert_eq!(view.scroll_offset, hits[0]);
        assert_eq!(view.find_next(), Some(hits[1]));
        assert_eq!(view.find_previous(), Some(hits[0]));
        assert_eq!(view.find_previous(), Some(hits[2]));
        assert_eq!(view.find_next(), Some(hits[0]));
    }

    #[test]
    fn stable_scroll_anchor_survives_insertions_and_rewrap_at_multiple_widths() {
        let (mut view, theme) = state();
        view.resize(36, 14, &theme);
        for index in 0..12 {
            view.push_turn(
                format!("message-{index} with a long body that wraps across the terminal width"),
                false,
                &theme,
            );
        }
        let target_index = view
            .entries
            .iter()
            .position(|entry| entry.id == "speech-6")
            .unwrap();
        let target_start = view.entry_line_starts[target_index];
        view.scroll_offset = target_start + 2;
        view.sticky_scroll = false;
        view.scroll_anchor = view.anchor_at(view.scroll_offset);
        let expected = view.scroll_anchor.clone().unwrap();
        assert_eq!(expected.entry_id, "speech-6");

        view.entries.insert(
            0,
            super::LedgerEntry {
                id: "inserted-before".into(),
                raw_text: "earlier message".into(),
                label: None,
                kind: super::EntryKind::Speech { is_user: false },
                status: None,
                receipt_id: None,
                diff: None,
                diff_additions: None,
                diff_deletions: None,
                output_omitted_chars: None,
            },
        );
        view.recompute_layout(&theme);
        let resolved = view.anchor_at(view.scroll_offset).unwrap();
        assert_eq!(resolved.entry_id, "speech-6");
        assert_eq!(resolved.visual_subrow, expected.visual_subrow);

        for width in [24, 48, 31, 72] {
            view.resize(width, 14, &theme);
            let resolved = view.anchor_at(view.scroll_offset).unwrap();
            assert_eq!(resolved.entry_id, "speech-6", "width {width}");
            let target_lines = view
                .entries
                .iter()
                .position(|entry| entry.id == "speech-6")
                .map(|i| {
                    let start = view.entry_line_starts[i];
                    let end = view
                        .entry_line_starts
                        .get(i + 1)
                        .copied()
                        .unwrap_or(view.total_lines);
                    end.saturating_sub(start)
                })
                .unwrap();
            assert_eq!(
                resolved.visual_subrow,
                expected.visual_subrow.min(target_lines.saturating_sub(1)),
                "width {width}"
            );
        }
    }

    #[test]
    fn deleted_scroll_anchor_falls_forward_deterministically() {
        let (mut view, theme) = state();
        view.resize(40, 10, &theme);
        for index in 0..12 {
            view.push_turn(
                format!("entry {index} with wrapping content"),
                false,
                &theme,
            );
        }
        let index = view
            .entries
            .iter()
            .position(|entry| entry.id == "speech-5")
            .unwrap();
        view.scroll_offset = view.entry_line_starts[index];
        view.sticky_scroll = false;
        view.scroll_anchor = view.anchor_at(view.scroll_offset);
        view.entries.remove(index);
        view.recompute_layout(&theme);
        assert_eq!(
            view.anchor_at(view.scroll_offset).unwrap().entry_id,
            "speech-6"
        );
    }

    #[test]
    fn streaming_rows_while_scrolled_up_accumulate_and_jump_end_clears() {
        let (mut view, theme) = state();
        for index in 0..40 {
            view.push_turn(format!("entry {index}"), false, &theme);
        }
        view.scroll_up(5);
        assert!(!view.sticky_scroll);
        let before = view.pending_new_content;
        view.push_turn("streamed latest row".into(), false, &theme);
        assert!(view.pending_new_content > before);
        view.jump_end();
        assert_eq!(view.pending_new_content, 0);
        assert!(view.sticky_scroll);
    }

    #[test]
    fn sticky_streaming_and_noop_reflow_do_not_show_new_content() {
        let (mut view, theme) = state();
        view.push_turn("entry".into(), false, &theme);
        view.push_turn("entry two".into(), false, &theme);
        assert_eq!(view.pending_new_content, 0);
        view.scroll_up(1);
        let before = view.pending_new_content;
        view.replace_speech_by_id("speech-1", "entry two".into(), &theme);
        assert_eq!(view.pending_new_content, before);
        view.resize(view.terminal_width, view.terminal_height, &theme);
        assert_eq!(view.pending_new_content, before);
        let mut changed_theme = theme.clone();
        changed_theme.primary = Color::Blue;
        view.recompute_layout(&changed_theme);
        assert_eq!(view.pending_new_content, before);
    }

    #[test]
    fn scrollbar_handlers_ignore_content_that_does_not_overflow() {
        let (mut view, _) = state();
        view.total_lines = 10;
        view.viewport_height = 10;
        view.max_scroll_offset = 0;
        view.scroll_offset = 0;
        view.sticky_scroll = true;

        view.handle_scrollbar_click(1, 30);
        view.handle_scrollbar_drag(9, 30, 0);

        assert_eq!(view.scroll_offset, 0);
        assert!(view.sticky_scroll);
    }

    #[test]
    fn scrollbar_geometry_handles_zero_dimensions_without_overflow() {
        assert_eq!(
            ScrollbarGeometry::new(100, 0),
            ScrollbarGeometry {
                track_start: super::FIELD_TOP,
                track_height: 0,
                thumb_height: 0,
            }
        );
        assert_eq!(
            ScrollbarGeometry::new(0, 10),
            ScrollbarGeometry {
                track_start: super::FIELD_TOP,
                track_height: 10,
                thumb_height: 0,
            }
        );
        let huge = ScrollbarGeometry::new(usize::MAX, usize::MAX);
        assert!(huge.thumb_top(usize::MAX, usize::MAX) <= huge.track_height);
    }

    #[test]
    fn scrollbar_geometry_is_shared_by_thumb_paint_and_drag_mapping() {
        let geometry = ScrollbarGeometry::new(30, 10);
        assert_eq!(geometry.thumb_height, 3);
        assert_eq!(geometry.thumb_top(20, 0), 0);
        assert_eq!(geometry.thumb_top(20, 20), 7);

        // A drag to either painted thumb endpoint maps back to the matching
        // scroll endpoint, using the same track dimensions as hit-testing.
        for (offset, expected_top) in [(0, 0), (20, 7)] {
            assert_eq!(geometry.thumb_top(20, offset), expected_top);
            let available = geometry.track_height - geometry.thumb_height;
            let mapped = expected_top * 20 / available;
            assert_eq!(mapped, offset);
        }
    }

    #[test]
    fn scrollbar_drag_grab_at_center_keeps_thumb_position_stable() {
        let geometry = ScrollbarGeometry::new(20, 10);
        let max_scroll = 10;
        let scroll_offset = 4;
        let thumb_top = geometry.thumb_top(max_scroll, scroll_offset);
        let grab_offset = 2;
        let pointer = (geometry.track_start + thumb_top + grab_offset) as u16;
        assert_eq!(
            geometry.thumb_grab_offset(max_scroll, scroll_offset, pointer),
            Some(grab_offset)
        );
        let mapped_top = (pointer as usize - geometry.track_start - grab_offset)
            .min(geometry.track_height - geometry.thumb_height);
        assert_eq!(mapped_top, thumb_top);
        assert_eq!(
            geometry.scroll_offset_for_drag(max_scroll, pointer, grab_offset),
            Some(scroll_offset)
        );
    }

    #[test]
    fn scrollbar_drag_grab_clamps_to_top_and_bottom_bounds() {
        let geometry = ScrollbarGeometry::new(30, 10);
        let max_scroll = 20;
        let grab_offset = 1;
        assert_eq!(
            geometry.scroll_offset_for_drag(max_scroll, 0, grab_offset),
            Some(0)
        );
        assert_eq!(
            geometry.scroll_offset_for_drag(max_scroll, u16::MAX, grab_offset),
            Some(max_scroll)
        );
    }

    #[test]
    fn scrollbar_grab_rejects_pointer_outside_track_and_thumb() {
        let geometry = ScrollbarGeometry::new(30, 10);
        let max_scroll = 20;
        let scroll_offset = 8;
        let thumb_top = geometry.thumb_top(max_scroll, scroll_offset);
        assert_eq!(
            geometry.thumb_grab_offset(max_scroll, scroll_offset, 0),
            None
        );
        assert_eq!(
            geometry.thumb_grab_offset(
                max_scroll,
                scroll_offset,
                (geometry.track_start + geometry.track_height) as u16
            ),
            None
        );
        assert_eq!(
            geometry.thumb_grab_offset(
                max_scroll,
                scroll_offset,
                (geometry.track_start + thumb_top - 1) as u16
            ),
            None
        );
    }

    #[test]
    fn clear_visible_transcript_preserves_daemon_projections() {
        let (mut view, theme) = state();
        view.push_turn("user transcript".into(), true, &theme);
        view.push_turn("assistant transcript".into(), false, &theme);
        view.push_activity("tool-1", '•', "tool transcript".into(), "complete", &theme);
        view.set_find_query("transcript");
        assert!(view.find_next().is_some());

        view.generation = super::GenerationState::Generating;
        view.queue_depth = 3;
        view.tasks = vec![super::TaskItem {
            id: Some("task-1".into()),
            text: "daemon task".into(),
            status: "active".into(),
            done_when: None,
            verification: None,
        }];
        view.review = Some(super::ReviewSnapshot {
            verdict: "continue".into(),
            reason: "daemon review".into(),
            next_step: "wait".into(),
            review_error: None,
        });
        view.model = Some("model-id".into());
        view.owner = Some("daemon-owner".into());
        view.view_only = Some(true);
        view.usage_in = Some(10);
        view.usage_out = Some(20);
        view.usage_requests = Some(2);
        view.stop_reason = Some("daemon stopped".into());

        view.clear_visible_transcript();

        assert!(view.turns.is_empty());
        assert!(view.entries.is_empty());
        assert!(view.wrapped_lines.is_empty());
        assert!(view.line_markers.is_empty());
        assert!(view.line_rails.is_empty());
        assert_eq!(view.total_lines, 0);
        assert_eq!(view.max_scroll_offset, 0);
        assert_eq!(view.scroll_offset, 0);
        assert!(view.sticky_scroll);
        assert_eq!(view.find_query(), None);
        assert_eq!(view.find_hit_count(), 0);
        assert_eq!(view.find_current_line(), None);
        assert_eq!(view.generation, super::GenerationState::Generating);
        assert_eq!(view.queue_depth, 3);
        assert_eq!(view.tasks.len(), 1);
        assert_eq!(
            view.review.as_ref().map(|review| review.verdict.as_str()),
            Some("continue")
        );
        assert_eq!(view.model.as_deref(), Some("model-id"));
        assert_eq!(view.owner.as_deref(), Some("daemon-owner"));
        assert_eq!(view.view_only, Some(true));
        assert_eq!(view.usage_in, Some(10));
        assert_eq!(view.usage_out, Some(20));
        assert_eq!(view.usage_requests, Some(2));
        assert_eq!(view.stop_reason.as_deref(), Some("daemon stopped"));
    }

    #[test]
    fn find_recomputes_and_invalidates_selection_after_layout_change() {
        let (mut view, theme) = state();
        view.push_turn("needle one".into(), false, &theme);
        view.set_find_query("needle");
        assert_eq!(view.find_hit_count(), 1);
        assert!(view.find_next().is_some());

        view.push_turn("needle two".into(), false, &theme);
        assert_eq!(view.find_hit_count(), 2);
        assert_eq!(view.find_current_line(), None);
        assert_eq!(view.find_next(), Some(view.find_hits[0]));
    }

    #[test]
    fn help_builds_structured_rows_and_scrolls_with_finite_bounds() {
        let mut help = HelpView::new("");
        assert!(help.total_rows() > 2);
        assert!(help.rows.iter().any(|row| matches!(
            row,
            crate::help_surface::HelpRow::Command { name, .. } if *name == "/model"
        )));
        help.end(80, 24);
        let at_end = help.scroll_offset;
        assert!(at_end <= help.total_rows());
        help.scroll_down(99, 80, 24);
        assert_eq!(help.scroll_offset, at_end);
        help.home();
        assert_eq!(help.scroll_offset, 0);
    }

    #[test]
    fn help_drops_controls_and_bounds_source() {
        let help = HelpView::new("a\n\tb\u{7f}");
        assert!(!help.query.contains('\n'));
        assert!(!help.query.contains('\t'));
        assert!(!help.query.contains('\u{7f}'));
        assert!(help.query.chars().count() <= super::HELP_MAX_QUERY_CHARS);
    }

    #[test]
    fn help_filter_ranks_prefix_before_substring_and_bounds_the_query() {
        let mut help = HelpView::new("");
        help.push_char('m');
        assert!(help.is_filtering());
        assert!(help.rows.iter().any(|row| matches!(
            row,
            crate::help_surface::HelpRow::Command { name, .. } if *name == "/model"
        )));
        help.backspace();
        assert!(!help.is_filtering());
        for _ in 0..(super::HELP_MAX_QUERY_CHARS + 10) {
            help.push_char('x');
        }
        assert_eq!(help.query.chars().count(), super::HELP_MAX_QUERY_CHARS);
    }

    #[test]
    fn compact_receipt_renders_bounded_static_line_without_source_prose() {
        let (mut view, theme) = state();
        view.push_compact_receipt("compact:1", Some(12), Some(34), &theme);
        let text = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(text.contains("COMPACT covers:12 through:34"));
        assert!(!text.contains("summary"));
    }

    #[test]
    fn update_activity_rejects_non_activity_ids() {
        let (mut view, theme) = state();
        view.push_turn_with_id("shared-id", "assistant truth".into(), false, &theme);
        view.update_activity("shared-id", "succeeded", &theme);

        let speech = view
            .entries
            .iter()
            .find(|entry| entry.id == "shared-id")
            .unwrap();
        assert!(matches!(
            speech.kind,
            super::EntryKind::Speech { is_user: false }
        ));
        assert_eq!(speech.status, None);
    }

    #[test]
    fn update_gate_rejects_non_gate_ids() {
        let (mut view, theme) = state();
        view.push_activity("shared-id", '>', "read file".into(), "running", &theme);
        view.update_gate("shared-id", "allowed", &theme);
        view.update_gate_answer("shared-id", "yes", &theme);

        let activity = view
            .entries
            .iter()
            .find(|entry| entry.id == "shared-id")
            .unwrap();
        assert!(matches!(activity.kind, super::EntryKind::Activity { .. }));
        assert_eq!(activity.status.as_deref(), Some("running"));
        assert_eq!(activity.raw_text, "read file");
    }

    #[test]
    fn activity_update_rejects_compact_and_gate_ids() {
        let (mut view, theme) = state();
        view.push_compact_receipt("shared-id", Some(1), Some(2), &theme);
        view.update_activity("shared-id", "succeeded", &theme);
        assert!(!view.update_activity_result("shared-id", "result", "succeeded", &theme));
        view.update_gate("shared-id", "allowed", &theme);
        view.update_gate_answer("shared-id", "yes", &theme);

        let entry = view
            .entries
            .iter()
            .find(|entry| entry.id == "shared-id")
            .unwrap();
        assert!(matches!(entry.kind, super::EntryKind::Compact { .. }));
        assert_eq!(entry.status, None);
        assert!(entry.raw_text.is_empty());
    }

    #[test]
    fn activity_projection_clears_stale_omission_counts_but_preserves_receipts() {
        let (mut view, theme) = state();
        view.push_activity_with_projection(
            "tool-1",
            '>',
            "read big.txt".into(),
            "succeeded",
            Some("receipt-1".into()),
            None,
            Some(4096),
            &theme,
        );
        view.push_activity_with_receipt(
            "tool-1",
            '>',
            "short output".into(),
            "succeeded",
            None,
            &theme,
        );

        let entry = view
            .entries
            .iter()
            .find(|entry| entry.id == "tool-1")
            .unwrap();
        assert_eq!(entry.output_omitted_chars, None);
        assert_eq!(entry.receipt_id.as_deref(), Some("receipt-1"));
        let rendered = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(!rendered.contains("4096 chars omitted"), "{rendered}");
    }

    #[test]
    fn clear_visible_transcript_resets_transient_navigation_state() {
        let (mut view, theme) = state();
        for index in 0..40 {
            view.push_turn(format!("old transcript {index}"), false, &theme);
        }
        view.set_find_query("old");
        assert!(view.find_next().is_some());
        view.scroll_up(3);
        view.pending_new_content = 3;

        view.clear_visible_transcript();

        assert!(view.turns.is_empty());
        assert!(view.entries.is_empty());
        assert!(view.wrapped_lines.is_empty());
        assert!(view.entry_line_starts.is_empty());
        assert!(view.line_markers.is_empty());
        assert!(view.line_rails.is_empty());
        assert!(view.line_rail_inks.is_empty());
        assert_eq!(view.scroll_offset, 0);
        assert_eq!(view.total_lines, 0);
        assert_eq!(view.max_scroll_offset, 0);
        assert!(view.scroll_anchor.is_none());
        assert!(view.sticky_scroll);
        assert_eq!(view.pending_new_content, 0);
        assert_eq!(view.find_query(), None);
        assert_eq!(view.find_hit_count(), 0);
        assert_eq!(view.find_current_line(), None);
    }

    #[test]
    fn glyph_capability_downgrade_reflows_existing_structural_text() {
        let (mut view, theme) = state();
        view.push_compact_receipt("compact", Some(1), Some(2), &theme);
        let rendered = |view: &ViewState| {
            view.wrapped_lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .map(|span| span.text.as_str())
                .collect::<String>()
        };
        assert_eq!(view.line_markers.first().copied().flatten(), Some('◈'));

        view.set_glyph_tier(crate::capability::GlyphTier::Ascii, &theme);

        assert_eq!(view.glyph_tier, crate::capability::GlyphTier::Ascii);
        assert_eq!(view.line_markers.first().copied().flatten(), Some('*'));
        let ascii = rendered(&view);
        assert!(ascii.contains("COMPACT covers:1 through:2"), "{ascii}");
        assert!(!ascii.contains('◈'), "{ascii}");
    }
}

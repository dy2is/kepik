//! Inspector island: queue, tasks, review, context, and debug views.
//!
//! These daemon projections used to be flattened into one ` · ` notice row.
//! The inspector is an L2 tonal island with a tab strip, readable rows,
//! scrolling, and — on the queue tab — edit/cancel actions that go through
//! the daemon's `queue_edit`/`queue_cancel` RPCs. The island itself never
//! sends anything: `handle_key` returns a command and `app` owns the RPC,
//! its correlation, and the resulting notice.

use crate::capability::GlyphTier;
use crate::composer::ComposerDraft;
use crate::diff_view::{clip_cells, wrap_words};
use crate::notices::bounded_context_string;
use crate::picker::{island_frame, island_styles, layout_tier, IslandRung, LayoutTier};
use crate::state::{
    DeepThinkProbeVerdict, DeepThinkView, ReviewSnapshot, SwarmAgentView, SwarmLeaseView,
    SwarmReportView, SwarmView, TaskItem, WorkingNote, TODO_TEXT_MAX,
};
use crate::surface::{structural_glyph, CellStyle, Rect, Surface};
use crate::theme::Theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use crossterm::style::Color;
use kepik_types::{ReportConfidence, SteeringSeam, SubagentSteerAction, TerritoryAccessMode};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

/// Longest queue text the inline editor accepts (characters).
pub(crate) const QUEUE_EDIT_MAX_CHARS: usize = 4000;
const LABEL_WIDTH: usize = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InspectorTab {
    Queue,
    Tasks,
    Review,
    Context,
    Swarm,
    Reasoning,
    Debug,
}

impl InspectorTab {
    pub(crate) const ALL: [Self; 7] = [
        Self::Queue,
        Self::Tasks,
        Self::Review,
        Self::Context,
        Self::Swarm,
        Self::Reasoning,
        Self::Debug,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Queue => "Queue",
            Self::Tasks => "Tasks",
            Self::Review => "Review",
            Self::Context => "Context",
            Self::Swarm => "Swarm",
            Self::Reasoning => "Reasoning",
            Self::Debug => "Info",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0)
    }

    fn step(self, forward: bool) -> Self {
        let len = Self::ALL.len();
        let index = self.index();
        Self::ALL[if forward {
            (index + 1) % len
        } else {
            (index + len - 1) % len
        }]
    }
}

/// The `/context` report is fetched on demand; its lifecycle is explicit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ContextReport {
    NotRequested,
    Loading,
    Ready(Vec<(String, String)>),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueueEdit {
    pub(crate) qid: String,
    pub(crate) draft: ComposerDraft,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Inspector {
    pub(crate) tab: InspectorTab,
    /// Selected queue row (queue tab).
    pub(crate) selected: usize,
    /// First visible content row (other tabs).
    pub(crate) scroll: usize,
    pub(crate) editing: Option<QueueEdit>,
    /// A first `x` arms cancellation for this qid; a second `x` sends it.
    pub(crate) confirm_cancel: Option<String>,
    pub(crate) context: ContextReport,
    pub(crate) debug: Vec<(String, String)>,
    /// Bounded Sub-Agents vNext swarm projection rendered by the `Swarm` tab.
    pub(crate) swarm: SwarmView,
    /// Bounded DeepThink vNext reasoning & sources projection rendered by the
    /// `Reasoning` tab.
    pub(crate) deepthink: DeepThinkView,
    /// Words for an in-flight queue RPC (`saving q-1`), cleared on its ack.
    pub(crate) busy: Option<String>,
}

impl Inspector {
    pub(crate) fn new(tab: InspectorTab) -> Self {
        Self {
            tab,
            selected: 0,
            scroll: 0,
            editing: None,
            confirm_cancel: None,
            context: ContextReport::NotRequested,
            debug: Vec::new(),
            swarm: SwarmView::default(),
            deepthink: DeepThinkView::default(),
            busy: None,
        }
    }

    pub(crate) fn show(&mut self, tab: InspectorTab) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll = 0;
            self.editing = None;
            self.confirm_cancel = None;
        }
    }

    /// Synchronize the inspector's swarm projection from `ViewState::swarm`.
    pub(crate) fn set_swarm(&mut self, swarm: SwarmView) {
        self.swarm = swarm;
    }

    /// Synchronize the inspector's DeepThink projection from `ViewState::deepthink`.
    pub(crate) fn set_deepthink(&mut self, deepthink: DeepThinkView) {
        self.deepthink = deepthink;
    }
}

/// The daemon projections the inspector displays. Borrowed per frame.
#[derive(Clone, Copy)]
pub(crate) struct InspectorData<'a> {
    pub(crate) queue: &'a [Value],
    pub(crate) tasks: &'a [TaskItem],
    pub(crate) working_notes: &'a [WorkingNote],
    pub(crate) review: Option<&'a ReviewSnapshot>,
}

/// What `app` must do after a key.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InspectorCommand {
    None,
    Close,
    SendEdit { qid: String, text: String },
    SendCancel { qid: String },
    Notice(String),
}

fn sanitize(value: &str, max: usize) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect()
}

/// One queue item as displayed. Only scalar `qid`/`state`/`text` fields the
/// daemon reported are read; nothing is inferred.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueueRow {
    pub(crate) qid: Option<String>,
    pub(crate) state: Option<String>,
    pub(crate) text: String,
}

pub(crate) fn queue_rows(queue: &[Value]) -> Vec<QueueRow> {
    queue
        .iter()
        .take(crate::notices::MAX_QUEUE_NOTICE_ROWS * 4)
        .filter_map(|item| {
            let field = |key: &str| item.get(key).and_then(crate::notices::bounded_queue_field);
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .map(|text| sanitize(text, QUEUE_EDIT_MAX_CHARS))
                .unwrap_or_default();
            let row = QueueRow {
                qid: field("qid"),
                state: field("state"),
                text,
            };
            (row.qid.is_some() || row.state.is_some() || !row.text.trim().is_empty()).then_some(row)
        })
        .collect()
}

/// Bounded label/value rows for a daemon context report.
pub(crate) fn context_rows(result: &Value) -> Result<Vec<(String, String)>, String> {
    let Some(result) = result.as_object() else {
        return Err("daemon returned no bounded report".into());
    };
    let mut rows = Vec::new();
    for (key, label) in [
        ("events", "Events"),
        ("user_messages", "User messages"),
        ("assistant_messages", "Assistant messages"),
        ("tool_receipts", "Tool receipts"),
    ] {
        if let Some(value) = result.get(key).and_then(Value::as_u64) {
            rows.push((label.to_owned(), value.to_string()));
        }
    }
    if let Some(value) = result.get("token_estimate") {
        if let Some(number) = value.as_u64() {
            rows.push(("Token estimate".to_owned(), number.to_string()));
        } else if let Some(text) = bounded_context_string(value) {
            rows.push(("Token estimate".to_owned(), text));
        }
    }
    if let Some(authoritative) = result.get("authoritative").and_then(Value::as_bool) {
        rows.push((
            "Authority".to_owned(),
            if authoritative {
                "authoritative".to_owned()
            } else {
                "estimate only (not authoritative)".to_owned()
            },
        ));
    }
    if let Some(reason) = result.get("reason").and_then(bounded_context_string) {
        rows.push(("Reason".to_owned(), reason));
    }
    if rows.is_empty() {
        return Err("daemon returned no bounded fields".into());
    }
    Ok(rows)
}

/// Readable rows from the bounded local diagnostics line. The line is the
/// single source (`notices::debug_notice`); this only relabels its scalar
/// `key=value` fields, so no daemon payload can reach the island. Marty UX
/// wave D5: the notice prefix became `info: ` (the tab reads "Info"); the
/// legacy `debug: ` prefix still strips, so an older payload relabels too.
pub(crate) fn debug_rows(notice: &str) -> Vec<(String, String)> {
    let body = notice
        .strip_prefix("info: ")
        .or_else(|| notice.strip_prefix("debug: "))
        .unwrap_or(notice);
    body.split_whitespace()
        .filter_map(|field| field.split_once('='))
        .map(|(key, value)| {
            let label = match key {
                "conn" => "Connection",
                "gen" => "Turn state",
                "entries" => "Ledger entries",
                "tasks" => "Tasks",
                "queue" => "Queue items",
                "wrapped" => "Wrapped rows",
                "viewport" => "Viewport rows",
                "max_scroll" => "Max scroll",
                "find" => "Find hits",
                "focus" => "View",
                "gate" => "Gate pending",
                "model" => "Model request",
                "context" => "Context request",
                "chat" => "Chat request",
                "reconnect" => "Reconnect attempt",
                "notice" => "Last notice class",
                other => other,
            };
            let value = match value {
                "true" => "pending",
                "false" => "none",
                other => other,
            };
            (label.to_owned(), value.to_owned())
        })
        .collect()
}

/// `info_detail_rows` keeps legacy usage separate from request-scoped context.
/// A picker catalog limit is model metadata, never the dispatched request's
/// denominator; mixed legacy usage samples do not prove a request total.
pub(crate) fn info_detail_rows(view: &crate::state::ViewState) -> Vec<(String, String)> {
    // The app does not request capabilities yet. Preserve the existing API
    // and show an unknown policy until it can supply the daemon's report.
    info_detail_rows_with_timeout(view, None)
}

/// Render a daemon-reported policy alongside session facts. The app must pass
/// the capabilities response's `approval_timeout_s`, not a local default or a
/// duration inferred from a gate's arrival time.
pub(crate) fn info_detail_rows_with_timeout(
    view: &crate::state::ViewState,
    approval_timeout_s: Option<u64>,
) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(session_id) = view.session_id.as_deref() {
        rows.push(("Session".to_owned(), session_id.to_owned()));
    }
    // Marty UX wave D8: the daemon-reported working directory, shown in
    // full. It is a fact of the session, so the tab shows it verbatim
    // rather than shortening it.
    if let Some(cwd) = view.cwd.as_deref() {
        rows.push((
            "Directory".to_owned(),
            crate::chrome::strip_windows_verbatim_prefix(cwd).into_owned(),
        ));
    }
    if let Some(model) = view.model.as_deref() {
        rows.push(("Model".to_owned(), model.to_owned()));
    }
    // w28-tui-chrome-stall: the daemon's approval deadline, beside the other
    // session/daemon facts. Read-only truth: `–` means this client was told
    // nothing, never that the daemon's compiled-in default applies.
    rows.push((
        "Approval timeout".to_owned(),
        approval_timeout_value(approval_timeout_s),
    ));
    // F6a4 — the request-scoped context fact, and the ONLY source of a
    // reported by the attempt, but this production daemon cannot yet attach
    // a route-qualified window. The picker limit is explicitly model catalog
    // metadata and is never a percentage denominator.
    if let Some(observation) = &view.context_observation {
        let dimension = |value: Option<u64>| {
            value.map_or_else(|| "not reported".to_owned(), |value| value.to_string())
        };
        let mut dimensions = vec![format!("{} input", observation.input_tokens)];
        // The two cache counters are reported only by providers whose input
        // count excludes them; an inclusive route reports none of them and
        // shows no cache row rather than a fabricated zero.
        if observation.cache_read_input_tokens.is_some() {
            dimensions.push(format!(
                "{} cache read",
                dimension(observation.cache_read_input_tokens)
            ));
        }
        if observation.cache_creation_input_tokens.is_some() {
            dimensions.push(format!(
                "{} cache created",
                dimension(observation.cache_creation_input_tokens)
            ));
        }
        dimensions.push(format!("{} output", dimension(observation.output_tokens)));
        rows.push((
            "Context (last request)".to_owned(),
            format!(
                "{} — provider-reported input/cache; output is shown for reference, not counted in ctx",
                dimensions.join(", ")
            ),
        ));
        match observation.context_window {
            Some(window) => rows.push((
                "Context window".to_owned(),
                format!(
                    "{window} tokens — {} used by the last request",
                    observation.percent_label()
                ),
            )),
            None => rows.push((
                "Context window".to_owned(),
                "unknown for the last request".to_owned(),
            )),
        }
    } else if let Some(window) = view
        .model
        .as_deref()
        .and_then(|model| view.catalog_windows.get(model))
        .filter(|window| **window > 0)
    {
        rows.push((
            "Model catalog window".to_owned(),
            format!("{window} tokens — model listing only; request limit not verified"),
        ));
    }
    if view.usage_in.is_some() || view.usage_out.is_some() || view.usage_requests.is_some() {
        let dimension = |value: Option<u64>| {
            value.map_or_else(|| "not reported".to_owned(), |value| value.to_string())
        };
        rows.push((
            "Legacy usage sample".to_owned(),
            format!(
                "{} in, {} out, {} requests — separate sample/aggregate; not ctx",
                dimension(view.usage_in),
                dimension(view.usage_out),
                dimension(view.usage_requests),
            ),
        ));
    }
    if let Some(reason) = view.stop_reason.as_deref() {
        rows.push(("Stop reason".to_owned(), reason.to_owned()));
    }
    rows
}

/// The Info-tab value for the approval deadline: the exact reported seconds,
/// or the `–` dash when the daemon has not reported one. Never a guessed
/// duration.
fn approval_timeout_value(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| "–".to_owned(), |seconds| format!("{seconds}s"))
}

/// Open the inspector on `tab`, or close it when that tab is already shown
/// (keyboard shortcuts toggle like Ctrl-H does for help).
pub(crate) fn toggle_tab(slot: &mut Option<Inspector>, tab: InspectorTab) {
    match slot {
        Some(inspector) if inspector.tab == tab && inspector.editing.is_none() => *slot = None,
        Some(inspector) => inspector.show(tab),
        None => *slot = Some(Inspector::new(tab)),
    }
}

/// Open (never close) the inspector on `tab`; used by slash commands.
pub(crate) fn open_tab(slot: &mut Option<Inspector>, tab: InspectorTab) {
    match slot {
        Some(inspector) => inspector.show(tab),
        None => *slot = Some(Inspector::new(tab)),
    }
}

/// Map a correlated context response to the inspector's report state.
pub(crate) fn context_report(response: &kepik_types::RpcResponse) -> ContextReport {
    if let Some(error) = response.error.as_ref() {
        return ContextReport::Failed(sanitize(&error.message, 160));
    }
    match response.result.as_ref().map(context_rows) {
        Some(Ok(rows)) => ContextReport::Ready(rows),
        Some(Err(reason)) => ContextReport::Failed(reason),
        None => ContextReport::Failed("daemon returned no result".into()),
    }
}

/// An in-flight `queue_edit`/`queue_cancel` request.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingQueueChange {
    pub(crate) request_id: Value,
    pub(crate) qid: String,
    pub(crate) cancel: bool,
}

impl PendingQueueChange {
    fn verb(&self) -> &'static str {
        if self.cancel {
            "cancel"
        } else {
            "edit"
        }
    }

    pub(crate) fn busy_text(&self) -> String {
        let action = if self.cancel { "cancelling" } else { "saving" };
        format!("{action} {}; waiting for the daemon", self.qid)
    }
}

/// What a queue-change acknowledgement produced.
pub(crate) struct QueueChangeOutcome {
    pub(crate) notice: String,
    /// The daemon refused because the item is no longer queued ("already
    /// left the queue", "unknown to the daemon"). The refusal is the
    /// daemon's own word about that row, so the projection may drop it
    /// instead of showing a queued row the daemon just contradicted.
    pub(crate) left_queue: Option<String>,
}

/// Correlate a response with the pending queue change (either id alias,
/// no coercion). Returns the outcome, or `None` when unrelated.
/// The queue itself changes only through the daemon's queue snapshot — or
/// through a refusal that names the row as gone.
pub(crate) fn acknowledge_queue_change(
    pending: &mut Option<PendingQueueChange>,
    inspector: Option<&mut Inspector>,
    response: &kepik_types::RpcResponse,
) -> Option<QueueChangeOutcome> {
    let change = pending.as_ref()?;
    if response.req_id.as_ref() != Some(&change.request_id)
        && response.id.as_ref() != Some(&change.request_id)
    {
        return None;
    }
    let change = pending.take()?;
    if let Some(inspector) = inspector {
        inspector.busy = None;
    }
    let verb = change.verb();
    if let Some(error) = response.error.as_ref() {
        let (reason, left) = match error.message.as_str() {
            message if message.contains("too_late") => (
                "already left the queue".to_owned(),
                Some(change.qid.clone()),
            ),
            message if message.contains("unknown_qid") => {
                ("unknown to the daemon".to_owned(), Some(change.qid.clone()))
            }
            message => (sanitize(message, 120), None),
        };
        // When the refusal names the row as gone and the projection follows,
        // the wording must say so: "queue unchanged" beside a dropped row is
        // a self-contradiction (spec §6.11 truthful totals). The tail stays
        // short enough to survive the 80-column band ellipsis whole.
        let tail = if left.is_some() {
            "view drops the row"
        } else {
            "queue unchanged"
        };
        return Some(QueueChangeOutcome {
            notice: format!("{} {verb} refused: {reason}; {tail}", change.qid),
            left_queue: left,
        });
    }
    let accepted = response
        .result
        .as_ref()
        .and_then(|result| result.get("accepted"))
        .and_then(Value::as_bool);
    let notice = if accepted == Some(true) {
        format!("queue {verb} acknowledged for {}", change.qid)
    } else {
        format!(
            "daemon did not confirm the queue {verb} for {}; check the queue view",
            change.qid
        )
    };
    Some(QueueChangeOutcome {
        notice,
        left_queue: None,
    })
}

// ── Content model ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Plain,
    Muted,
    Primary,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
struct Piece {
    text: String,
    tone: Tone,
    bold: bool,
}

fn piece(text: impl Into<String>, tone: Tone, bold: bool) -> Piece {
    Piece {
        text: text.into(),
        tone,
        bold,
    }
}

#[derive(Clone, Debug, Default)]
struct Row {
    pieces: Vec<Piece>,
    /// Queue item index this row belongs to (for selection fill).
    item: Option<usize>,
}

fn message(text: &str, width: usize) -> Vec<Row> {
    wrap_words(text, width)
        .into_iter()
        .map(|line| Row {
            pieces: vec![piece(line, Tone::Muted, false)],
            item: None,
        })
        .collect()
}

/// Shared label column for one inspector view: wide enough for the view's
/// longest label plus a separator cell, capped by a third of the row and
/// floored at six cells (§6.11 bounded tables). Long labels grow the column
/// instead of truncating while the interior has room to spare.
fn label_column(longest: usize, width: usize) -> usize {
    LABEL_WIDTH
        .max(longest.saturating_add(1))
        .min(width / 3)
        .max(6)
}

/// Label column + wrapped value, the shared shape of review/context/debug.
fn field_rows(
    label: &str,
    value: &str,
    tone: Tone,
    width: usize,
    glyph: GlyphTier,
    label_width: usize,
) -> Vec<Row> {
    let value_width = width.saturating_sub(label_width).max(1);
    let label_text = clip_cells(label, label_width.saturating_sub(1), glyph);
    let label_padding = " ".repeat(label_width.saturating_sub(label_text.width()));
    let value = if value.trim().is_empty() {
        "(empty)"
    } else {
        value
    };
    wrap_words(value, value_width)
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            let label = if index == 0 {
                format!("{label_text}{label_padding}")
            } else {
                " ".repeat(label_width)
            };
            Row {
                pieces: vec![
                    piece(label, Tone::Muted, false),
                    piece(line, tone, index == 0 && tone != Tone::Plain),
                ],
                item: None,
            }
        })
        .collect()
}

fn state_tone(state: &str) -> Tone {
    match state {
        "queued" => Tone::Primary,
        "injected" | "delivered" | "done" => Tone::Success,
        "cancelled" | "dropped" | "expired" => Tone::Warning,
        "failed" | "error" => Tone::Error,
        _ => Tone::Plain,
    }
}

fn task_marker(status: &str, glyph: GlyphTier) -> (&'static str, Tone) {
    match (status.to_ascii_lowercase().as_str(), glyph) {
        ("done" | "completed" | "complete", GlyphTier::UnicodeSafe) => ("✓", Tone::Success),
        ("done" | "completed" | "complete", GlyphTier::Ascii) => ("+", Tone::Success),
        ("active" | "in_progress" | "doing" | "running", GlyphTier::UnicodeSafe) => {
            ("◌", Tone::Primary)
        }
        ("active" | "in_progress" | "doing" | "running", GlyphTier::Ascii) => ("o", Tone::Primary),
        ("blocked" | "failed", _) => ("!", Tone::Error),
        _ => ("-", Tone::Plain),
    }
}

fn swarm_status_glyph(status: &str, terminal: bool, glyph: GlyphTier) -> (&'static str, Tone) {
    let lower = status.trim().to_ascii_lowercase();
    match (lower.as_str(), terminal, glyph) {
        ("completed" | "complete" | "done" | "ok" | "passed", _, GlyphTier::UnicodeSafe) => {
            ("✓", Tone::Success)
        }
        ("completed" | "complete" | "done" | "ok" | "passed", _, GlyphTier::Ascii) => {
            ("+", Tone::Success)
        }
        ("failed" | "error" | "stalled" | "timeout", _, _) => ("!", Tone::Error),
        ("cancelled" | "canceled" | "shutdown" | "interrupted" | "stopped" | "aborted", _, _) => {
            ("x", Tone::Warning)
        }
        (_, false, GlyphTier::UnicodeSafe) => ("◌", Tone::Primary),
        (_, false, GlyphTier::Ascii) => ("o", Tone::Primary),
        (_, true, _) => ("-", Tone::Muted),
    }
}

fn access_mode_badge(mode: TerritoryAccessMode) -> (&'static str, Tone) {
    match mode {
        TerritoryAccessMode::ReadOnly => ("ro", Tone::Muted),
        TerritoryAccessMode::ReadWrite => ("rw", Tone::Primary),
    }
}

fn confidence_badge(confidence: ReportConfidence) -> (&'static str, Tone) {
    match confidence {
        ReportConfidence::High => ("high", Tone::Success),
        ReportConfidence::Medium => ("medium", Tone::Primary),
        ReportConfidence::Low => ("low", Tone::Warning),
    }
}

fn steer_action_word(action: SubagentSteerAction) -> &'static str {
    match action {
        SubagentSteerAction::Queue => "queue",
        SubagentSteerAction::QueueEdit => "queue_edit",
        SubagentSteerAction::QueueCancel => "queue_cancel",
        SubagentSteerAction::Interrupt => "interrupt",
    }
}

fn steer_seam_word(seam: Option<SteeringSeam>) -> &'static str {
    match seam {
        Some(SteeringSeam::SeamA) => "seam A",
        Some(SteeringSeam::SeamC) => "seam C",
        None => "unassigned",
    }
}

fn format_meter_fraction(used: u64, cap: Option<u64>) -> String {
    match cap {
        Some(cap) => format!("{used}/{cap}"),
        None => format!("{used} (no cap)"),
    }
}

fn format_swarm_summary_line(swarm: &SwarmView, glyph: GlyphTier) -> String {
    let sep = if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let active = swarm.active_agent_count();
    let total = swarm.agents.len();
    let leases = swarm.active_lease_count();
    let tokens = swarm.reported_tokens_used();
    let steps = swarm.reported_steps_used();
    let mut parts = vec![
        format!("active {active}/{total}"),
        format!("leases {leases}"),
        format!("tokens {tokens}"),
        format!("steps {steps}"),
    ];
    if swarm.total_steers > 0 {
        parts.push(format!("steers {}", swarm.total_steers));
    }
    if swarm.omitted_agents > 0 {
        parts.push(format!("+{} older omitted", swarm.omitted_agents));
    }
    parts.join(sep)
}

fn ordered_swarm_tree(agents: &[SwarmAgentView]) -> Vec<(usize, u8)> {
    let mut visited = vec![false; agents.len()];
    let mut ordered = Vec::with_capacity(agents.len());

    fn push_subtree(
        idx: usize,
        visual_depth: u8,
        agents: &[SwarmAgentView],
        visited: &mut [bool],
        ordered: &mut Vec<(usize, u8)>,
    ) {
        if visited[idx] {
            return;
        }
        visited[idx] = true;
        let clamped_depth = visual_depth.min(kepik_types::MAX_SWARM_DEPTH);
        ordered.push((idx, clamped_depth));
        if clamped_depth >= kepik_types::MAX_SWARM_DEPTH {
            return;
        }
        let parent_handle = agents[idx].handle.as_str();
        for (child_idx, child) in agents.iter().enumerate() {
            if !visited[child_idx] && child.parent_handle.as_deref() == Some(parent_handle) {
                push_subtree(child_idx, clamped_depth + 1, agents, visited, ordered);
            }
        }
    }

    // Roots first: agents with no parent or whose parent is not in the retained set.
    for (idx, agent) in agents.iter().enumerate() {
        let has_retained_parent = agent
            .parent_handle
            .as_deref()
            .is_some_and(|parent| agents.iter().any(|candidate| candidate.handle == parent));
        if !has_retained_parent {
            let root_depth = agent.depth.min(kepik_types::MAX_SWARM_DEPTH);
            push_subtree(idx, root_depth, agents, &mut visited, &mut ordered);
        }
    }
    // Any remaining nodes (e.g. parent cycles or depth > 2 clamped) stay visible.
    for (idx, agent) in agents.iter().enumerate() {
        if !visited[idx] {
            let clamped = agent.depth.min(kepik_types::MAX_SWARM_DEPTH);
            ordered.push((idx, clamped));
            visited[idx] = true;
        }
    }
    ordered
}

fn append_swarm_report_rows(
    out: &mut Vec<Row>,
    indent: &str,
    report: &SwarmReportView,
    width: usize,
    glyph: GlyphTier,
) {
    let sep = if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let (conf_word, conf_tone) = confidence_badge(report.confidence);
    let outcome_word = if report.report_ok {
        "report ok"
    } else {
        "report error"
    };
    let outcome_tone = if report.report_ok {
        Tone::Success
    } else {
        Tone::Error
    };
    let evidence_badge = if report.unverified_count > 0 {
        format!(
            "evidence {} verified, {} unverified",
            report.verified_count, report.unverified_count
        )
    } else {
        format!("evidence {} verified", report.verified_count)
    };
    let evidence_tone = if report.unverified_count > 0 {
        Tone::Warning
    } else if report.verified_count > 0 {
        Tone::Success
    } else {
        Tone::Muted
    };
    let badge_line = format!("{outcome_word}{sep}conf {conf_word}{sep}{evidence_badge}");
    let body_width = width.saturating_sub(indent.width()).max(1);
    let wrapped = wrap_words(&badge_line, body_width);
    for (line_idx, line) in wrapped.into_iter().enumerate() {
        let tone = if line_idx == 0 {
            if !report.report_ok {
                outcome_tone
            } else if report.unverified_count > 0 {
                evidence_tone
            } else {
                conf_tone
            }
        } else {
            Tone::Muted
        };
        out.push(Row {
            pieces: vec![
                piece(indent.to_owned(), Tone::Plain, false),
                piece(clip_cells(&line, body_width, glyph), tone, line_idx == 0),
            ],
            item: None,
        });
    }
    if !report.answer.trim().is_empty() {
        let answer_text = format!("answer: {}", sanitize(&report.answer, 240));
        for line in wrap_words(&answer_text, body_width).into_iter().take(2) {
            out.push(Row {
                pieces: vec![
                    piece(indent.to_owned(), Tone::Plain, false),
                    piece(clip_cells(&line, body_width, glyph), Tone::Plain, false),
                ],
                item: None,
            });
        }
    }
    if let Some(err) = report.error.as_deref() {
        let err_text = format!("error: {}", sanitize(err, 160));
        for line in wrap_words(&err_text, body_width).into_iter().take(2) {
            out.push(Row {
                pieces: vec![
                    piece(indent.to_owned(), Tone::Plain, false),
                    piece(clip_cells(&line, body_width, glyph), Tone::Error, false),
                ],
                item: None,
            });
        }
    }
}

fn swarm_rows(swarm: &SwarmView, width: usize, glyph: GlyphTier) -> Vec<Row> {
    if swarm.is_empty() {
        return message("No sub-agents reported in this session.", width);
    }
    let sep = if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let mut out = Vec::new();
    let summary = format_swarm_summary_line(swarm, glyph);
    for line in wrap_words(&summary, width) {
        out.push(Row {
            pieces: vec![piece(clip_cells(&line, width, glyph), Tone::Muted, true)],
            item: None,
        });
    }

    // ── Sub-agent hierarchy (depth <= 2) ───────────────────────────────────
    let ordered = ordered_swarm_tree(&swarm.agents);
    for (idx, depth) in ordered {
        let agent = &swarm.agents[idx];
        let (status_icon, status_tone) = swarm_status_glyph(&agent.status, agent.terminal, glyph);
        let branch = match (depth, glyph) {
            (0 | 1, _) => "",
            (_, GlyphTier::UnicodeSafe) => "└─ ",
            (_, GlyphTier::Ascii) => "`- ",
        };
        let detail_indent = if branch.is_empty() { "  " } else { "     " };
        let status_word = clip_cells(&sanitize(&agent.status, 18), 12, glyph);
        let depth_tag = format!("d{depth}");
        // Commands such as /steer-agent take the handle.
        let handle = sanitize(&agent.handle, 32);
        let name = match agent.name.as_deref() {
            Some(name) => format!("{} ({handle})", sanitize(name, 32)),
            None => handle,
        };
        let header_line = format!("{branch}{status_icon} {status_word} {name} [{depth_tag}]");
        out.push(Row {
            pieces: vec![piece(
                clip_cells(&header_line, width, glyph),
                status_tone,
                true,
            )],
            item: None,
        });

        let detail_width = width.saturating_sub(detail_indent.width()).max(1);
        // Measured/reported token and step burn counters only (no invented %).
        let mut metrics = vec![
            format!(
                "steps {}",
                format_meter_fraction(u64::from(agent.step_n), agent.step_cap.map(u64::from))
            ),
            format!(
                "tokens {}",
                format_meter_fraction(agent.tokens_used, agent.token_cap)
            ),
        ];
        if !agent.model.trim().is_empty() {
            metrics.push(format!("model {}", sanitize(&agent.model, 32)));
        }
        // The engine states a child's resolved access mode directly; a vNext
        // child's access is carried by its leases instead, so only print a mode
        // the frame actually reported.
        if let Some(mode) = agent.mode.as_deref() {
            metrics.push(format!("mode {}", sanitize(mode, 8)));
        }
        if let Some(hits) = agent.blackboard_hits {
            metrics.push(format!("bb {hits}"));
        }
        if let Some(tool) = agent.active_tool.as_deref() {
            let word = crate::tool_grouping::tool_word(tool);
            metrics.push(format!("last tool {}", sanitize(word, 24)));
        }
        let metrics_line = metrics.join(sep);
        for line in wrap_words(&metrics_line, detail_width) {
            out.push(Row {
                pieces: vec![
                    piece(detail_indent.to_owned(), Tone::Plain, false),
                    piece(clip_cells(&line, detail_width, glyph), Tone::Muted, false),
                ],
                item: None,
            });
        }

        // An engine-owned child runs in its own journal; naming that session is
        // the only way an operator can inspect the work the report summarizes.
        if let Some(child_session) = agent.child_session_id.as_deref() {
            let session_text = format!("journal: {}", sanitize(child_session, 96));
            for line in wrap_words(&session_text, detail_width).into_iter().take(2) {
                out.push(Row {
                    pieces: vec![
                        piece(detail_indent.to_owned(), Tone::Plain, false),
                        piece(clip_cells(&line, detail_width, glyph), Tone::Muted, false),
                    ],
                    item: None,
                });
            }
        }

        if !agent.task.trim().is_empty() {
            let task_text = format!("task: {}", sanitize(&agent.task, 160));
            for line in wrap_words(&task_text, detail_width).into_iter().take(2) {
                out.push(Row {
                    pieces: vec![
                        piece(detail_indent.to_owned(), Tone::Plain, false),
                        piece(clip_cells(&line, detail_width, glyph), Tone::Plain, false),
                    ],
                    item: None,
                });
            }
        }

        if let Some(last_steer) = agent.steers.last() {
            let steer_text = format!(
                "steer: {} ({}) {}",
                steer_action_word(last_steer.action),
                steer_seam_word(last_steer.seam),
                last_steer
                    .instruction
                    .as_deref()
                    .map(|text| sanitize(text, 80))
                    .unwrap_or_else(|| sanitize(&last_steer.steering_id, 24)),
            );
            for line in wrap_words(&steer_text, detail_width).into_iter().take(2) {
                out.push(Row {
                    pieces: vec![
                        piece(detail_indent.to_owned(), Tone::Plain, false),
                        piece(clip_cells(&line, detail_width, glyph), Tone::Primary, false),
                    ],
                    item: None,
                });
            }
        }

        if let Some(reason) = agent.terminal_reason.as_deref() {
            let reason_text = format!("reason: {}", sanitize(reason, 120));
            for line in wrap_words(&reason_text, detail_width).into_iter().take(2) {
                out.push(Row {
                    pieces: vec![
                        piece(detail_indent.to_owned(), Tone::Plain, false),
                        piece(
                            clip_cells(&line, detail_width, glyph),
                            if agent.status == "failed" || agent.status == "error" {
                                Tone::Error
                            } else {
                                Tone::Muted
                            },
                            false,
                        ),
                    ],
                    item: None,
                });
            }
        }

        if let Some(report) = agent.report.as_ref() {
            append_swarm_report_rows(&mut out, detail_indent, report, width, glyph);
        }
    }

    // ── Active Territory Leases section ────────────────────────────────────
    let active_leases: Vec<&SwarmLeaseView> = swarm
        .agents
        .iter()
        .flat_map(|agent| agent.leases.iter())
        .filter(|lease| lease.active)
        .collect();
    out.push(Row {
        pieces: vec![piece(
            clip_cells(
                &format!("TERRITORY LEASES ({} active)", active_leases.len()),
                width,
                glyph,
            ),
            Tone::Muted,
            true,
        )],
        item: None,
    });
    if active_leases.is_empty() {
        out.push(Row {
            pieces: vec![piece(
                clip_cells("  no active territory leases", width, glyph),
                Tone::Muted,
                false,
            )],
            item: None,
        });
    } else {
        for lease in active_leases {
            let (mode_word, mode_tone) = access_mode_badge(lease.access_mode);
            let mut scope = lease.prefix.clone();
            if !lease.paths.is_empty() {
                scope.push_str(", ");
                scope.push_str(&lease.paths.join(", "));
            }
            let lease_line = format!("  [{mode_word}] {} -> {scope}", sanitize(&lease.handle, 24));
            for line in wrap_words(&lease_line, width) {
                out.push(Row {
                    pieces: vec![piece(clip_cells(&line, width, glyph), mode_tone, false)],
                    item: None,
                });
            }
        }
    }
    out
}

/// Public helper for rendering the Swarm inspector tab on a standalone surface
/// (used by integration tests and headless inspection harnesses without
/// touching `render.rs`).
pub fn render_swarm_inspector_text(
    view: &crate::state::ViewState,
    cols: usize,
    rows: usize,
    glyph: GlyphTier,
    theme: &Theme,
) -> Vec<String> {
    let mut inspector = Inspector::new(InspectorTab::Swarm);
    inspector.set_swarm(view.swarm.clone());
    let data = InspectorData {
        queue: &view.queue_items,
        tasks: &view.tasks,
        working_notes: &view.working_notes,
        review: view.review.as_ref(),
    };
    let mut buffer = vec![vec![crate::surface::CellState::default(); cols]; rows];
    {
        let mut surface = Surface::new(&mut buffer, cols, glyph);
        paint_inspector(
            &mut surface,
            &inspector,
            data,
            theme,
            &crate::color_anim::RowMotion::default(),
        );
    }
    buffer
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|cell| match &cell.content {
                    crate::surface::CellContent::Grapheme(text) => Some(text.as_str()),
                    crate::surface::CellContent::Continuation => None,
                })
                .collect::<String>()
        })
        .collect()
}

fn dt_probe_verdict_badge(
    verdict: DeepThinkProbeVerdict,
    glyph: GlyphTier,
) -> (&'static str, Tone) {
    match (verdict, glyph) {
        (DeepThinkProbeVerdict::Pass, GlyphTier::UnicodeSafe) => ("✓ PASS", Tone::Success),
        (DeepThinkProbeVerdict::Pass, GlyphTier::Ascii) => ("+ PASS", Tone::Success),
        (DeepThinkProbeVerdict::Falsified, GlyphTier::UnicodeSafe) => ("✕ FALSIFIED", Tone::Error),
        (DeepThinkProbeVerdict::Falsified, GlyphTier::Ascii) => ("x FALSIFIED", Tone::Error),
        (DeepThinkProbeVerdict::InDoubt, _) => ("? IN_DOUBT", Tone::Warning),
    }
}

fn format_reasoning_summary_line(dt: &DeepThinkView, glyph: GlyphTier) -> String {
    let sep = if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let mut parts = Vec::new();
    let regime = dt.depth.map_or("unassigned", |depth| depth.as_str());
    let phase = dt.phase.map_or("idle", |phase| phase.as_str());
    parts.push(format!("regime {regime}"));
    parts.push(format!("phase {phase}"));
    if dt.closed {
        parts.push("closed".to_owned());
    }
    let probes = match dt.budget.probes_allowed {
        Some(cap) => format!("probes {}/{cap}", dt.budget.probes_used),
        None => format!("probes {}", dt.budget.probes_used),
    };
    parts.push(probes);
    if let (Some(ind), Some(tot)) = (dt.budget.independent_sources, dt.budget.total_sources) {
        parts.push(format!("sources {ind}/{tot} ind"));
    }
    if dt.omitted_items > 0 {
        parts.push(format!("+{} older omitted", dt.omitted_items));
    }
    parts.join(sep)
}

fn reasoning_rows(dt: &DeepThinkView, width: usize, glyph: GlyphTier) -> Vec<Row> {
    if dt.is_empty() {
        return message("No DeepThink reasoning telemetry in this session.", width);
    }
    let sep = if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let mut out = Vec::new();

    // ── Header / Regime & Phase ────────────────────────────────────────────
    let summary = format_reasoning_summary_line(dt, glyph);
    for line in wrap_words(&summary, width) {
        out.push(Row {
            pieces: vec![piece(clip_cells(&line, width, glyph), Tone::Primary, true)],
            item: None,
        });
    }

    let mut meta_parts = Vec::new();
    if let Some(run_id) = dt.run_id.as_deref() {
        meta_parts.push(format!("run {}", sanitize(run_id, 32)));
    }
    if let Some(domain) = dt.domain.as_deref() {
        meta_parts.push(format!("domain {}", sanitize(domain, 24)));
    }
    if let Some(effort) = dt.effort.as_deref() {
        meta_parts.push(format!("effort {}", sanitize(effort, 24)));
    }
    if let Some(stakes) = dt.stakes.as_deref() {
        meta_parts.push(format!("stakes {}", sanitize(stakes, 24)));
    }
    if let (Some(elapsed), Some(cap)) = (dt.budget.seconds_elapsed, dt.budget.seconds_allowed) {
        meta_parts.push(format!("time {elapsed}s/{cap}s"));
    } else if let Some(cap) = dt.budget.seconds_allowed {
        meta_parts.push(format!("time cap {cap}s"));
    }
    if let Some(tokens) = dt.budget.tokens_used {
        let tok_label = format_meter_fraction(tokens, dt.budget.token_cap);
        meta_parts.push(format!("tokens {tok_label}"));
    }
    if let Some(note) = dt.budget.quota_note.as_deref() {
        meta_parts.push(format!("quota {}", sanitize(note, 64)));
    }
    if !meta_parts.is_empty() {
        for line in wrap_words(&meta_parts.join(sep), width) {
            out.push(Row {
                pieces: vec![piece(clip_cells(&line, width, glyph), Tone::Muted, false)],
                item: None,
            });
        }
    }

    if dt.closed || dt.score_summary.is_some() || dt.survivors.is_some() {
        let mut score_parts = Vec::new();
        if let Some(conv) = dt.converged {
            score_parts.push(if conv {
                "converged".to_owned()
            } else {
                "unconverged".to_owned()
            });
        }
        if let Some(surv) = dt.survivors {
            score_parts.push(format!("survivors {surv}"));
        }
        if let Some(killed) = dt.killed_by_probe {
            score_parts.push(format!("killed {killed}"));
        }
        if let Some(text) = dt.score_summary.as_deref() {
            score_parts.push(sanitize(text, 120));
        }
        if !score_parts.is_empty() {
            let tone = match dt.converged {
                Some(true) => Tone::Success,
                Some(false) => Tone::Warning,
                None => Tone::Plain,
            };
            for line in wrap_words(&format!("synthesis: {}", score_parts.join(sep)), width) {
                out.push(Row {
                    pieces: vec![piece(clip_cells(&line, width, glyph), tone, false)],
                    item: None,
                });
            }
        }
    }

    // ── Verified Provenance Citations ──────────────────────────────────────
    let verified_count = dt.verified_provenance_count();
    out.push(Row {
        pieces: vec![piece(
            clip_cells(
                &format!(
                    "PROVENANCE ({verified_count}/{} verified)",
                    dt.provenance.len()
                ),
                width,
                glyph,
            ),
            Tone::Muted,
            true,
        )],
        item: None,
    });
    if dt.provenance.is_empty() {
        out.push(Row {
            pieces: vec![piece(
                clip_cells("  no provenance citations recorded", width, glyph),
                Tone::Muted,
                false,
            )],
            item: None,
        });
    } else {
        for prov in &dt.provenance {
            let (badge, tone) = match (prov.verified, glyph) {
                (true, GlyphTier::UnicodeSafe) => ("✓ verified", Tone::Success),
                (true, GlyphTier::Ascii) => ("+ verified", Tone::Success),
                (false, _) => ("? unverified", Tone::Warning),
            };
            let line_text = match prov.source.as_deref() {
                Some(src) => format!(
                    "  [{badge}] {} ({})",
                    sanitize(&prov.pointer, 96),
                    sanitize(src, 64)
                ),
                None => format!("  [{badge}] {}", sanitize(&prov.pointer, 96)),
            };
            for line in wrap_words(&line_text, width) {
                out.push(Row {
                    pieces: vec![piece(clip_cells(&line, width, glyph), tone, false)],
                    item: None,
                });
            }
        }
    }

    // ── Active Scratchpad Refs ─────────────────────────────────────────────
    out.push(Row {
        pieces: vec![piece(
            clip_cells(
                &format!("SCRATCHPAD ({} refs)", dt.scratch_refs.len()),
                width,
                glyph,
            ),
            Tone::Muted,
            true,
        )],
        item: None,
    });
    if dt.scratch_refs.is_empty() {
        out.push(Row {
            pieces: vec![piece(
                clip_cells("  no active scratchpad refs", width, glyph),
                Tone::Muted,
                false,
            )],
            item: None,
        });
    } else {
        for scratch in &dt.scratch_refs {
            let mut parts = vec![sanitize(&scratch.path, 96)];
            if let Some(digest) = scratch.digest.as_deref() {
                parts.push(format!("cas {}", sanitize(digest, 32)));
            }
            if let Some(bytes) = scratch.bytes {
                parts.push(format!("{bytes} B"));
            }
            if let Some(note) = scratch.note.as_deref() {
                parts.push(sanitize(note, 80));
            }
            let row_text = format!("  {}", parts.join(sep));
            for line in wrap_words(&row_text, width) {
                out.push(Row {
                    pieces: vec![piece(clip_cells(&line, width, glyph), Tone::Plain, false)],
                    item: None,
                });
            }
        }
    }

    // ── Falsification Probes & Dead-End Branches ───────────────────────────
    let dead_candidates: Vec<_> = dt.candidates.iter().filter(|c| c.dead).collect();
    let falsified_probes: Vec<_> = dt
        .probes
        .iter()
        .filter(|p| p.verdict == DeepThinkProbeVerdict::Falsified)
        .collect();
    out.push(Row {
        pieces: vec![piece(
            clip_cells(
                &format!(
                    "FALSIFIED / DEAD ENDS ({} branches, {} probes)",
                    dead_candidates.len(),
                    dt.probes.len()
                ),
                width,
                glyph,
            ),
            Tone::Muted,
            true,
        )],
        item: None,
    });
    if dead_candidates.is_empty() && dt.probes.is_empty() && dt.critiques.is_empty() {
        out.push(Row {
            pieces: vec![piece(
                clip_cells("  no falsification checks recorded", width, glyph),
                Tone::Muted,
                false,
            )],
            item: None,
        });
    } else {
        for cand in dead_candidates {
            let reason = cand
                .reason
                .as_deref()
                .map(|r| format!(" ({})", sanitize(r, 80)))
                .unwrap_or_default();
            let row_text = format!(
                "  DEAD {}: {}{reason}",
                sanitize(&cand.cid, 24),
                sanitize(&cand.claim, 96)
            );
            for line in wrap_words(&row_text, width) {
                out.push(Row {
                    pieces: vec![piece(clip_cells(&line, width, glyph), Tone::Error, false)],
                    item: None,
                });
            }
        }
        for probe in &dt.probes {
            let (badge, tone) = dt_probe_verdict_badge(probe.verdict, glyph);
            let mut row_text = format!(
                "  {badge} {}: {}",
                sanitize(&probe.probe_id, 24),
                sanitize(&probe.summary, 96)
            );
            if let (Some(ind), Some(tot)) = (probe.independent_sources, probe.total_sources) {
                row_text.push_str(&format!(" [sources {ind}/{tot} ind]"));
            }
            for line in wrap_words(&row_text, width) {
                out.push(Row {
                    pieces: vec![piece(clip_cells(&line, width, glyph), tone, false)],
                    item: None,
                });
            }
        }
        if falsified_probes.is_empty() {
            for crit in dt.critiques.iter().filter(|c| c.kills_branch) {
                let target = crit
                    .target_cid
                    .as_deref()
                    .map(|c| format!(" {}", sanitize(c, 24)))
                    .unwrap_or_default();
                let row_text = format!("  DEAD{target}: {}", sanitize(&crit.note, 96));
                for line in wrap_words(&row_text, width) {
                    out.push(Row {
                        pieces: vec![piece(clip_cells(&line, width, glyph), Tone::Error, false)],
                        item: None,
                    });
                }
            }
        }
    }

    // ── Epistemic <nullspace> Deliberated Omissions ────────────────────────
    out.push(Row {
        pieces: vec![piece(
            clip_cells(
                &format!("NULLSPACE (<nullspace> {} omissions)", dt.nullspace.len()),
                width,
                glyph,
            ),
            Tone::Muted,
            true,
        )],
        item: None,
    });
    if dt.nullspace.is_empty() {
        out.push(Row {
            pieces: vec![piece(
                clip_cells("  no deliberated omissions recorded", width, glyph),
                Tone::Muted,
                false,
            )],
            item: None,
        });
    } else {
        for item in &dt.nullspace {
            let branch = item
                .branch
                .as_deref()
                .map(|b| format!(" [{}]", sanitize(b, 24)))
                .unwrap_or_default();
            let row_text = format!(
                "  <nullspace:{}>{branch} {}",
                sanitize(&item.tag, 24),
                sanitize(&item.reason, 120)
            );
            for line in wrap_words(&row_text, width) {
                out.push(Row {
                    pieces: vec![piece(clip_cells(&line, width, glyph), Tone::Warning, false)],
                    item: None,
                });
            }
        }
    }

    out
}

/// Public helper for rendering the Reasoning / Sources inspector tab on a
/// standalone surface without touching `render.rs`.
pub fn render_reasoning_inspector_text(
    view: &crate::state::ViewState,
    cols: usize,
    rows: usize,
    glyph: GlyphTier,
    theme: &Theme,
) -> Vec<String> {
    let mut inspector = Inspector::new(InspectorTab::Reasoning);
    inspector.set_deepthink(view.deepthink.clone());
    let data = InspectorData {
        queue: &view.queue_items,
        tasks: &view.tasks,
        working_notes: &view.working_notes,
        review: view.review.as_ref(),
    };
    let mut buffer = vec![vec![crate::surface::CellState::default(); cols]; rows];
    {
        let mut surface = Surface::new(&mut buffer, cols, glyph);
        paint_inspector(
            &mut surface,
            &inspector,
            data,
            theme,
            &crate::color_anim::RowMotion::default(),
        );
    }
    buffer
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|cell| match &cell.content {
                    crate::surface::CellContent::Grapheme(text) => Some(text.as_str()),
                    crate::surface::CellContent::Continuation => None,
                })
                .collect::<String>()
        })
        .collect()
}

fn content_rows(
    inspector: &Inspector,
    data: InspectorData<'_>,
    width: usize,
    glyph: GlyphTier,
) -> Vec<Row> {
    let width = width.max(1);
    match inspector.tab {
        InspectorTab::Queue => {
            let rows = queue_rows(data.queue);
            if rows.is_empty() {
                // Never claim "not reported": an empty projection may also
                // mean a snapshot arrived empty or a refused row was dropped.
                return message("No queued items.", width);
            }
            let mut out = Vec::new();
            // Column budget: the state and qid columns yield before the text
            // column, and every column is clipped at a cell-safe boundary.
            let state_budget = 12.min(width / 4).max(1);
            fn state_of(row: &QueueRow) -> &str {
                row.state.as_deref().unwrap_or("unknown")
            }
            let state_width = rows
                .iter()
                .map(|row| clip_cells(state_of(row), state_budget, glyph).width())
                .max()
                .unwrap_or(0);
            for (index, row) in rows.iter().enumerate() {
                let selected = index == inspector.selected;
                let rail = if selected {
                    structural_glyph(glyph, '▸', '>')
                } else {
                    ' '
                };
                let state_text = format!(
                    "{:<state_width$}",
                    clip_cells(state_of(row), state_width, glyph)
                );
                let qid = row.qid.as_deref().unwrap_or("no qid");
                let prefix = format!("{rail} ");
                let fixed = prefix.width() + state_text.width() + 4;
                // The qid column yields before the text column and never
                // takes more than a third of the row.
                let qid_budget = qid
                    .width()
                    .min(width / 3)
                    .min(width.saturating_sub(fixed + 4));
                let qid_text = clip_cells(qid, qid_budget, glyph);
                let used = fixed + qid_text.width();
                let text_width = width.saturating_sub(used).max(1);
                let lines = wrap_words(&row.text, text_width);
                let first = if selected {
                    lines.first().cloned().unwrap_or_default()
                } else {
                    clip_cells(&row.text, text_width, glyph)
                };
                out.push(Row {
                    pieces: vec![
                        piece(prefix, Tone::Primary, true),
                        piece(state_text, state_tone(state_of(row)), true),
                        piece("  ", Tone::Plain, false),
                        piece(qid_text, Tone::Muted, false),
                        piece("  ", Tone::Plain, false),
                        piece(first, Tone::Plain, selected),
                    ],
                    item: Some(index),
                });
                if selected {
                    // The selected item shows its full text (bounded), and
                    // any lines held back are counted, never dropped.
                    let extra = lines.len().saturating_sub(7);
                    for line in lines.into_iter().skip(1).take(6) {
                        out.push(Row {
                            pieces: vec![
                                piece(" ".repeat(used), Tone::Plain, false),
                                piece(line, Tone::Plain, false),
                            ],
                            item: Some(index),
                        });
                    }
                    if extra > 0 {
                        let more = match glyph {
                            GlyphTier::Ascii => "...",
                            GlyphTier::UnicodeSafe => "…",
                        };
                        out.push(Row {
                            pieces: vec![
                                piece(" ".repeat(used), Tone::Plain, false),
                                piece(
                                    format!("{more} {extra} more lines hidden"),
                                    Tone::Muted,
                                    false,
                                ),
                            ],
                            item: Some(index),
                        });
                    }
                }
            }
            out
        }
        InspectorTab::Tasks => {
            if data.tasks.is_empty() && data.working_notes.is_empty() {
                return message("The daemon has not reported tasks.", width);
            }
            let mut out = Vec::new();
            for task in data.tasks {
                // The status column is clipped at a cell-safe boundary so a
                // long daemon status cannot push the text off the frame.
                let status = clip_cells(&sanitize(&task.status, 24), 11, glyph);
                let (marker, tone) = task_marker(&task.status, glyph);
                let head = format!("{marker} {status:<11} ");
                let text_width = width.saturating_sub(head.width()).max(1);
                for (index, line) in wrap_words(&sanitize(&task.text, 400), text_width)
                    .into_iter()
                    .enumerate()
                {
                    out.push(Row {
                        pieces: vec![
                            piece(
                                if index == 0 {
                                    head.clone()
                                } else {
                                    " ".repeat(head.width())
                                },
                                tone,
                                true,
                            ),
                            piece(line, Tone::Plain, false),
                        ],
                        item: None,
                    });
                }
                for (label, value) in [
                    ("done when", task.done_when.as_deref()),
                    ("verified", task.verification.as_deref()),
                ] {
                    if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                        let text = format!("{label}: {}", sanitize(value, TODO_TEXT_MAX));
                        for line in wrap_words(&text, text_width) {
                            out.push(Row {
                                pieces: vec![
                                    piece(" ".repeat(head.width()), Tone::Plain, false),
                                    piece(line, Tone::Muted, false),
                                ],
                                item: None,
                            });
                        }
                    }
                }
            }
            if !data.working_notes.is_empty() {
                out.push(Row {
                    pieces: vec![piece("Working notes", Tone::Primary, true)],
                    item: None,
                });
                let column = label_column("Constraint".width(), width);
                for note in data.working_notes {
                    out.extend(field_rows(
                        note.label,
                        &note.text,
                        Tone::Plain,
                        width,
                        glyph,
                        column,
                    ));
                }
            }
            out
        }
        InspectorTab::Review => {
            let Some(review) = data.review else {
                return message("The daemon has not reported a completion review.", width);
            };
            let mut out = Vec::new();
            let verdict = sanitize(&review.verdict, 64);
            let tone = match verdict.as_str() {
                "done" | "complete" | "pass" | "passed" | "ok" => Tone::Success,
                "needs_work" | "incomplete" | "partial" => Tone::Warning,
                "fail" | "failed" => Tone::Error,
                _ => Tone::Plain,
            };
            // One column for the whole view; sized to its longest label
            // ("Review error") so the conditional row cannot reflow the rest.
            let column = label_column("Review error".width(), width);
            out.extend(field_rows("Verdict", &verdict, tone, width, glyph, column));
            out.extend(field_rows(
                "Reason",
                &sanitize(&review.reason, 512),
                Tone::Plain,
                width,
                glyph,
                column,
            ));
            out.extend(field_rows(
                "Next step",
                &sanitize(&review.next_step, 256),
                Tone::Plain,
                width,
                glyph,
                column,
            ));
            if let Some(error) = &review.review_error {
                out.extend(field_rows(
                    "Review error",
                    &sanitize(error, 512),
                    Tone::Error,
                    width,
                    glyph,
                    column,
                ));
            }
            out
        }
        InspectorTab::Context => match &inspector.context {
            ContextReport::NotRequested => {
                message("Press Ctrl-I or run /context to request a report.", width)
            }
            ContextReport::Loading => message("Requesting the context report...", width),
            ContextReport::Failed(reason) => {
                let mut rows = field_rows(
                    "Unavailable",
                    reason,
                    Tone::Error,
                    width,
                    glyph,
                    label_column("Unavailable".width(), width),
                );
                rows.extend(message("Ctrl-I retries the request.", width));
                rows
            }
            ContextReport::Ready(fields) => {
                let column = label_column(
                    fields
                        .iter()
                        .map(|(label, _)| label.width())
                        .max()
                        .unwrap_or(0),
                    width,
                );
                fields
                    .iter()
                    .flat_map(|(label, value)| {
                        field_rows(label, value, Tone::Plain, width, glyph, column)
                    })
                    .collect()
            }
        },
        InspectorTab::Swarm => swarm_rows(&inspector.swarm, width, glyph),
        InspectorTab::Reasoning => reasoning_rows(&inspector.deepthink, width, glyph),
        InspectorTab::Debug => {
            if inspector.debug.is_empty() {
                return message("No diagnostics collected yet.", width);
            }
            let column = label_column(
                inspector
                    .debug
                    .iter()
                    .map(|(label, _)| label.width())
                    .max()
                    .unwrap_or(0),
                width,
            );
            inspector
                .debug
                .iter()
                .flat_map(|(label, value)| {
                    field_rows(label, value, Tone::Plain, width, glyph, column)
                })
                .collect()
        }
    }
}

// ── Geometry ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InspectorGeometry {
    pub(crate) panel: Rect,
    pub(crate) list: Rect,
}

/// Overlay at every width (§10.5: the transcript is never crushed by a
/// docked rail). Below the Regular tier the panel spans nearly the full
/// width with the spec's one-cell island inset (§4), so the field cannot
/// show through a wide gutter at the overlay's left edge.
pub(crate) fn inspector_geometry(
    cols: usize,
    rows: usize,
    content_len: usize,
    editing: bool,
) -> Option<InspectorGeometry> {
    let (width, x) = match layout_tier(cols) {
        LayoutTier::Regular => {
            let width = 100.min(cols.saturating_sub(4));
            (width, (cols.saturating_sub(width)) / 2)
        }
        LayoutTier::Wide | LayoutTier::Compact | LayoutTier::Minimal | LayoutTier::Recovery => {
            (cols.saturating_sub(2), 1)
        }
    };
    // Border(2) + tabs + seam + hint (+ edit field).
    let chrome = 5 + usize::from(editing);
    let desired = content_len.max(3).saturating_add(chrome);
    let panel = overlay_rect(cols, rows, width, x, desired)?;
    let interior = inner(panel);
    let list_h = interior.h.checked_sub(chrome - 2)?;
    if list_h == 0 {
        return None;
    }
    Some(InspectorGeometry {
        panel,
        list: Rect::new(interior.x, interior.y + 2, interior.w, list_h),
    })
}

/// A centered island that honors the caller's horizontal placement, unlike
/// `centered_island` which enforces a two-cell breathing margin at every
/// width. The vertical bias matches the other islands (slightly above
/// center) and the same minimum-size guards apply.
fn overlay_rect(
    cols: usize,
    rows: usize,
    width: usize,
    x: usize,
    desired_height: usize,
) -> Option<Rect> {
    if cols < 24 || rows < 8 {
        return None;
    }
    let width = width
        .min(cols.saturating_sub(2))
        .max(24.min(cols.saturating_sub(2)));
    let x = x.min(cols.saturating_sub(width));
    // Field viewport (spec §3.6, like palette_rect/help_geometry): a long
    // content list never covers the notice band or the status lane; the
    // island scrolls instead.
    let height = desired_height.min(crate::state::field_height(rows)).max(3);
    let preferred_y = rows.saturating_sub(height) / 2;
    let y = crate::state::field_panel_top(rows, height, preferred_y.saturating_sub(1))?;
    Some(Rect::new(x, y, width, height))
}

/// Interior with a one-cell breathing gutter inside the border.
fn inner(panel: Rect) -> Rect {
    let interior = panel.inset(1, 1);
    Rect::new(
        interior.x + 1,
        interior.y,
        interior.w.saturating_sub(2),
        interior.h,
    )
}

fn list_width(cols: usize, rows: usize) -> usize {
    inspector_geometry(cols, rows, 1, false).map_or(cols.saturating_sub(4), |g| g.list.w)
}

fn window_start(selected_rows: (usize, usize), list_rows: usize, total: usize) -> usize {
    if total <= list_rows {
        return 0;
    }
    let (first, last) = selected_rows;
    let mut start = first.saturating_sub(list_rows / 3);
    if last >= start + list_rows {
        start = last + 1 - list_rows;
    }
    start.min(total - list_rows)
}

/// Screen rows of the Queue tab's item rows, for capability-gated hover
/// hit-testing (rank 5). Mirrors `paint_inspector`'s layout exactly — same
/// probe width, same re-layout, same window — so the pointer and the paint
/// can never disagree about which row is under it. Read-only.
pub(crate) fn queue_row_items(
    inspector: &Inspector,
    data: InspectorData<'_>,
    cols: usize,
    rows: usize,
    glyph: GlyphTier,
) -> Option<Vec<(usize, usize)>> {
    if inspector.tab != InspectorTab::Queue {
        return None;
    }
    let probe_width = list_width(cols, rows);
    let content = content_rows(inspector, data, probe_width, glyph);
    let geometry = inspector_geometry(cols, rows, content.len(), inspector.editing.is_some())?;
    let list = geometry.list;
    let content = if list.w == probe_width {
        content
    } else {
        content_rows(inspector, data, list.w, glyph)
    };
    let first = content
        .iter()
        .position(|row| row.item == Some(inspector.selected))
        .unwrap_or(0);
    let last = content
        .iter()
        .rposition(|row| row.item == Some(inspector.selected))
        .unwrap_or(first);
    let start = window_start((first, last), list.h, content.len());
    Some(
        content
            .iter()
            .skip(start)
            .take(list.h)
            .enumerate()
            .filter_map(|(offset, row)| row.item.map(|item| (list.y + offset, item)))
            .collect(),
    )
}

// ── Keys ────────────────────────────────────────────────────────────────────

impl Inspector {
    pub(crate) fn navigate(
        &mut self,
        motion: crate::scroll::Scroll,
        data: InspectorData<'_>,
        cols: usize,
        rows: usize,
    ) {
        // Moving focus cancels an armed queue removal, including wheel input.
        self.confirm_cancel = None;
        let len = content_rows(self, data, list_width(cols, rows), GlyphTier::Ascii).len();
        let page = inspector_geometry(cols, rows, len, false)
            .map_or(1, |geometry| geometry.list.h)
            .max(1);
        if self.tab == InspectorTab::Queue {
            self.selected = motion.position(self.selected, queue_rows(data.queue).len(), page);
        } else {
            let max = len.saturating_sub(page);
            self.scroll = motion.position(self.scroll, max + 1, page);
        }
    }

    /// Route one key. The island owns navigation and printable input while
    /// it is open; control shortcuts stay with `app`.
    pub(crate) fn handle_key(
        &mut self,
        key: KeyEvent,
        data: InspectorData<'_>,
        cols: usize,
        rows: usize,
    ) -> InspectorCommand {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if let Some(edit) = self.editing.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    self.editing = None;
                    return InspectorCommand::Notice("queue edit discarded; nothing sent".into());
                }
                KeyCode::Enter => {
                    let text = edit.draft.as_str().trim().to_owned();
                    if text.is_empty() {
                        return InspectorCommand::Notice(
                            "queue text cannot be empty; edit not sent".into(),
                        );
                    }
                    let qid = edit.qid.clone();
                    self.editing = None;
                    return InspectorCommand::SendEdit { qid, text };
                }
                KeyCode::Backspace => {
                    edit.draft.backspace();
                }
                KeyCode::Delete => {
                    edit.draft.delete();
                }
                KeyCode::Left => {
                    edit.draft.move_left();
                }
                KeyCode::Right => {
                    edit.draft.move_right();
                }
                KeyCode::Home => {
                    edit.draft.move_home();
                }
                KeyCode::End => {
                    edit.draft.move_end();
                }
                KeyCode::Char(character)
                    if plain
                        && !character.is_control()
                        && edit.draft.as_str().chars().count() < QUEUE_EDIT_MAX_CHARS =>
                {
                    edit.draft.insert_str(&character.to_string());
                }
                _ => {}
            }
            return InspectorCommand::None;
        }

        if let Some(motion) = crate::scroll::Scroll::key(key.code) {
            self.navigate(motion, data, cols, rows);
            return InspectorCommand::None;
        }
        let armed = self.confirm_cancel.take();
        match key.code {
            KeyCode::Esc => return InspectorCommand::Close,
            KeyCode::Tab | KeyCode::Right => {
                let next = self.tab.step(true);
                self.show(next);
            }
            KeyCode::BackTab | KeyCode::Left => {
                let previous = self.tab.step(false);
                self.show(previous);
            }
            KeyCode::Char(digit @ '1'..='7') if plain => {
                let index = digit as usize - '1' as usize;
                self.show(InspectorTab::ALL[index]);
            }
            KeyCode::Char(action @ ('e' | 'x')) if plain && self.tab == InspectorTab::Queue => {
                let rows = queue_rows(data.queue);
                let Some(row) = rows.get(self.selected) else {
                    return InspectorCommand::Notice("no queued item selected".into());
                };
                let Some(qid) = row.qid.clone() else {
                    return InspectorCommand::Notice(
                        "this queue item has no qid; the daemon cannot change it".into(),
                    );
                };
                if let Some(state) = row.state.as_deref().filter(|state| *state != "queued") {
                    return InspectorCommand::Notice(format!(
                        "{qid} is {state}; only queued items can change"
                    ));
                }
                if self.busy.is_some() {
                    return InspectorCommand::Notice(
                        "a queue change is pending; no duplicate sent".into(),
                    );
                }
                if action == 'e' {
                    self.editing = Some(QueueEdit {
                        qid,
                        draft: ComposerDraft::from(row.text.as_str()),
                    });
                } else if armed.as_deref() == Some(qid.as_str()) {
                    return InspectorCommand::SendCancel { qid };
                } else {
                    self.confirm_cancel = Some(qid.clone());
                    return InspectorCommand::Notice(format!(
                        "press x again to cancel {qid}; any other key keeps it"
                    ));
                }
            }
            _ => {}
        }
        InspectorCommand::None
    }
}

// ── Paint ───────────────────────────────────────────────────────────────────

fn tone_color(tone: Tone, theme: &Theme) -> Color {
    match tone {
        Tone::Plain => theme.on_surface,
        Tone::Muted => theme.on_surface_variant,
        Tone::Primary => theme.primary,
        Tone::Success => theme.success,
        Tone::Warning => theme.warning,
        Tone::Error => theme.error,
    }
}

/// Number of queue items the island can render (the notice-row bound).
pub(crate) fn queue_shown(queue: &[Value]) -> usize {
    queue_rows(queue).len()
}

/// Renderable queue items in the daemon snapshot, even beyond the render
/// bound, so a truncated table can say how many rows were held back.
pub(crate) fn queue_total(queue: &[Value]) -> usize {
    queue
        .iter()
        .filter(|item| {
            let has = |key: &str| item.get(key).and_then(crate::notices::bounded_queue_field);
            item.get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
                || has("qid").is_some()
                || has("state").is_some()
        })
        .count()
}

fn tab_count(tab: InspectorTab, inspector: &Inspector, data: InspectorData<'_>) -> Option<String> {
    match tab {
        InspectorTab::Queue => {
            let shown = queue_shown(data.queue);
            let total = queue_total(data.queue);
            Some(if shown < total {
                // The render bound held rows back: say so with the true
                // daemon total, never a capped count presented as N.
                format!("{shown} of {total}")
            } else {
                total.to_string()
            })
        }
        InspectorTab::Tasks if !data.tasks.is_empty() => {
            let done = data
                .tasks
                .iter()
                .filter(|task| task.status == "done")
                .count();
            Some(format!("done {done} of {}", data.tasks.len()))
        }
        InspectorTab::Swarm if !inspector.swarm.is_empty() => Some(format!(
            "{}/{}",
            inspector.swarm.active_agent_count(),
            inspector.swarm.agents.len()
        )),
        InspectorTab::Reasoning if !inspector.deepthink.is_empty() => {
            Some(inspector.deepthink.depth.map_or_else(
                || format!("{}p", inspector.deepthink.provenance.len()),
                |d| d.as_str().to_owned(),
            ))
        }
        _ => None,
    }
}

/// Paint the island. Returns the edit caret position when the queue editor
/// is active so the renderer can place the real terminal cursor there.
pub(crate) fn paint_inspector(
    surface: &mut Surface<'_>,
    inspector: &Inspector,
    data: InspectorData<'_>,
    theme: &Theme,
    motion: &crate::color_anim::RowMotion,
) -> Option<(usize, usize)> {
    let glyph = surface.glyph();
    let probe_width = list_width(surface.width(), surface.height());
    let rows = content_rows(inspector, data, probe_width, glyph);
    let editing = inspector.editing.is_some();
    let Some(geometry) = inspector_geometry(surface.width(), surface.height(), rows.len(), editing)
    else {
        paint_fallback(surface, inspector, data, theme);
        return None;
    };
    let panel = geometry.panel;
    let chrome = island_styles(theme, IslandRung::Panel);
    let bg = chrome.fill;
    let base = chrome.base;
    let muted = chrome.muted;
    let border = chrome.border;
    let selected_style = chrome.selected;
    surface.fill(panel, base);
    island_frame(surface, panel, border, false);
    let interior = inner(panel);

    // ── Title + tab strip ──────────────────────────────────────────────────
    let title = "INSPECT";
    let mut x = interior.x;
    x += surface.text(x, interior.y, interior.w, title, chrome.title);
    let full: Vec<(InspectorTab, String)> = InspectorTab::ALL
        .iter()
        .map(|tab| {
            let label = match tab_count(*tab, inspector, data) {
                Some(count) => format!("{} {count}", tab.label()),
                _ => tab.label().to_owned(),
            };
            (*tab, label)
        })
        .collect();
    let strip_width: usize = full.iter().map(|(_, label)| label.width() + 4).sum();
    let right = interior.right();
    if title.len() + 2 + strip_width <= interior.w {
        x += 2;
        for (tab, label) in &full {
            let active = *tab == inspector.tab;
            let rail = if active {
                structural_glyph(glyph, '▸', '>')
            } else {
                ' '
            };
            let text = format!("{rail} {label}");
            let style = if active { selected_style } else { muted };
            x += surface.text(x, interior.y, right.saturating_sub(x), &text, style);
            x += surface.text(x, interior.y, right.saturating_sub(x), "  ", base);
        }
    } else {
        // Narrow: only the active tab, its count, position, and switch key.
        let label = full
            .iter()
            .find(|(tab, _)| *tab == inspector.tab)
            .map_or(inspector.tab.label().to_owned(), |(_, label)| label.clone());
        let position = format!(
            "  {} {label} ({}/{}) ",
            structural_glyph(glyph, '▸', '>'),
            inspector.tab.index() + 1,
            InspectorTab::ALL.len()
        );
        x += surface.text(
            x,
            interior.y,
            right.saturating_sub(x),
            &position,
            selected_style,
        );
        // The hint row already names Tab; repeat it here only when it fits.
        if right.saturating_sub(x) >= "  Tab next".len() {
            surface.text(x, interior.y, right.saturating_sub(x), "  Tab next", muted);
        }
    }
    surface.seam(panel.inset(1, 1), interior.y + 1, border);

    // ── Content ────────────────────────────────────────────────────────────
    let list = geometry.list;
    // Content was laid out for the probe width; re-lay if the panel differs.
    let rows = if list.w == probe_width {
        rows
    } else {
        content_rows(inspector, data, list.w, glyph)
    };
    let start = if inspector.tab == InspectorTab::Queue {
        let first = rows
            .iter()
            .position(|row| row.item == Some(inspector.selected))
            .unwrap_or(0);
        let last = rows
            .iter()
            .rposition(|row| row.item == Some(inspector.selected))
            .unwrap_or(first);
        window_start((first, last), list.h, rows.len())
    } else {
        inspector.scroll.min(rows.len().saturating_sub(list.h))
    };
    for (offset, row) in rows.iter().skip(start).take(list.h).enumerate() {
        let y = list.y + offset;
        let selected = inspector.tab == InspectorTab::Queue
            && row.item.is_some()
            && row.item == Some(inspector.selected);
        // Rank 5/6: the selected Queue row swaps outright to the secondary
        // container pair; a presentation-only RowMotion override carries the
        // animated crossfade / hover wash (keyed by the queue item index).
        let animated = row
            .item
            .and_then(|item| motion.row(crate::color_anim::SurfaceId::Inspector, item));
        let row_bg = match animated {
            Some(m) => m.bg,
            None if selected => theme.secondary_container,
            None => bg,
        };
        surface.fill(
            Rect::new(list.x, y, list.w, 1),
            CellStyle { bg: row_bg, ..base },
        );
        let styles: Vec<(String, CellStyle)> = row
            .pieces
            .iter()
            .map(|piece| {
                // A selected row remaps every piece to the sanctioned
                // container ink, not just plain text: field tones (primary,
                // muted, success) were measured below the contrast floor on
                // the selection fill (spec §2). The words and weights carry
                // the tone signal while the row is selected. A hover/press
                // override (fg = None) washes the fill and keeps the tones.
                let fg = match animated.and_then(|m| m.fg) {
                    Some(fg) => fg,
                    None if selected => theme.on_secondary_container,
                    None => tone_color(piece.tone, theme),
                };
                (
                    piece.text.clone(),
                    CellStyle {
                        fg,
                        bg: row_bg,
                        // M3 Expressive rank 4 (emphasized typography): the
                        // selected row swaps regular->bold at the SAME size.
                        bold: selected || animated.is_some_and(|m| m.bold) || piece.bold,
                        italic: false,
                        underline: false,
                        strike: false,
                    },
                )
            })
            .collect();
        let runs: Vec<(&str, CellStyle)> = styles
            .iter()
            .map(|(text, style)| (text.as_str(), *style))
            .collect();
        surface.runs(list.x, y, list.w, &runs);
    }

    // ── Edit field ─────────────────────────────────────────────────────────
    let mut caret = None;
    let hint_y = interior.bottom().saturating_sub(1);
    if let Some(edit) = inspector.editing.as_ref() {
        let y = hint_y.saturating_sub(1);
        // The edit well uses the selection pair (spec §6.11): the field is
        // the focused control, not another elevation rung.
        let field = CellStyle {
            fg: theme.selection_fg,
            bg: theme.selection_bg,
            ..CellStyle::default()
        };
        surface.fill(Rect::new(interior.x, y, interior.w, 1), field);
        let label = format!("EDIT {} {} ", edit.qid, structural_glyph(glyph, '›', '>'));
        let label = clip_cells(&label, interior.w / 2, glyph);
        let label_width = surface.text(
            interior.x,
            y,
            interior.w,
            &label,
            CellStyle {
                fg: theme.selection_fg,
                bold: true,
                ..field
            },
        );
        let field_x = interior.x + label_width;
        let field_w = interior.w.saturating_sub(label_width + 1).max(1);
        // Keep the caret visible: show the tail that ends at the cursor.
        let before = &edit.draft.as_str()[..edit.draft.cursor()];
        let before = crate::markdown::sanitize_text(before).replace('\n', " ");
        let mut skip = 0;
        let graphemes: Vec<&str> =
            unicode_segmentation::UnicodeSegmentation::graphemes(before.as_str(), true).collect();
        while graphemes[skip..].concat().width() >= field_w && skip < graphemes.len() {
            skip += 1;
        }
        let visible_before = graphemes[skip..].concat();
        let after = crate::markdown::sanitize_text(&edit.draft.as_str()[edit.draft.cursor()..])
            .replace('\n', " ");
        let text = format!("{visible_before}{after}");
        surface.text(field_x, y, field_w, &text, field);
        caret = Some((field_x + visible_before.width(), y));
    }

    // ── Hint row ───────────────────────────────────────────────────────────
    let position = if inspector.tab == InspectorTab::Queue {
        let total = queue_total(data.queue);
        let shown = queue_shown(data.queue);
        if shown < total {
            // The render bound held rows back; say so instead of stopping
            // silently. (Windowed rows within the bound scroll via Up/Down.)
            // Half the row, so the key hint survives beside it.
            let label = format!("showing {shown} of {total} queued items");
            clip_cells(&label, interior.w / 2, glyph)
        } else {
            String::new()
        }
    } else if rows.len() > list.h {
        format!(
            "rows {}-{}/{}",
            start + 1,
            (start + list.h).min(rows.len()),
            rows.len()
        )
    } else {
        String::new()
    };
    let (hint, hint_style) = if let Some(busy) = inspector.busy.as_deref() {
        (
            busy.to_owned(),
            CellStyle {
                fg: theme.primary,
                ..base
            },
        )
    } else if editing {
        (
            "Enter save · Esc discard · Left/Right move".to_owned(),
            muted,
        )
    } else if let Some(qid) = inspector.confirm_cancel.as_deref() {
        (
            format!("x again cancels {qid} · any other key keeps it"),
            CellStyle {
                fg: theme.warning,
                bold: true,
                ..base
            },
        )
    } else if inspector.tab == InspectorTab::Queue && interior.w >= 56 {
        (
            "Up/Down select · e edit · x cancel · Tab views · Esc close".to_owned(),
            muted,
        )
    } else if inspector.tab == InspectorTab::Queue {
        ("e edit · x cancel · Esc close".to_owned(), muted)
    } else if interior.w >= 48 {
        (
            "Up/Down scroll · Tab/1-7 views · Esc close".to_owned(),
            muted,
        )
    } else {
        ("Tab views · Esc close".to_owned(), muted)
    };
    let hint = if glyph == GlyphTier::Ascii {
        hint.replace('·', "|")
    } else {
        hint
    };
    let position_width = position.width();
    let hint_width = interior
        .w
        .saturating_sub(position_width + usize::from(position_width > 0) * 2);
    surface.text(
        interior.x,
        hint_y,
        hint_width,
        &clip_cells(&hint, hint_width, glyph),
        hint_style,
    );
    if position_width > 0 && position_width < interior.w {
        surface.text(
            interior.right() - position_width,
            hint_y,
            position_width,
            &position,
            muted,
        );
    }
    caret
}

/// Terminals too small for an island keep the active view discoverable as
/// one opaque band, reusing the bounded one-line notice text.
fn paint_fallback(
    surface: &mut Surface<'_>,
    inspector: &Inspector,
    data: InspectorData<'_>,
    theme: &Theme,
) {
    let Some(row) = crate::state::fallback_row(surface.height()) else {
        return;
    };
    let style = CellStyle {
        fg: theme.on_surface,
        bg: theme.surface_container_high,
        ..CellStyle::default()
    };
    surface.fill(Rect::new(0, row, surface.width(), 1), style);
    let summary = match inspector.tab {
        InspectorTab::Queue => crate::notices::queue_notice(data.queue),
        InspectorTab::Tasks if data.tasks.is_empty() && !data.working_notes.is_empty() => {
            format!("Working notes ({})", data.working_notes.len())
        }
        InspectorTab::Tasks => crate::notices::task_notice(data.tasks),
        InspectorTab::Review => crate::notices::review_notice(data.review),
        InspectorTab::Swarm => {
            if inspector.swarm.is_empty() {
                "no sub-agents".to_owned()
            } else {
                format_swarm_summary_line(&inspector.swarm, surface.glyph())
            }
        }
        InspectorTab::Reasoning => {
            if inspector.deepthink.is_empty() {
                "no deepthink data".to_owned()
            } else {
                format_reasoning_summary_line(&inspector.deepthink, surface.glyph())
            }
        }
        InspectorTab::Context | InspectorTab::Debug => inspector.tab.label().to_owned(),
    };
    let summary = summary.lines().map(str::trim).collect::<Vec<_>>().join(" ");
    let sep = if surface.glyph() == GlyphTier::Ascii {
        "|"
    } else {
        "·"
    };
    let text = format!(" {} {sep} Esc close {sep} {summary}", inspector.tab.label());
    let text = clip_cells(&text, surface.width(), surface.glyph());
    surface.text(0, row, surface.width(), &text, style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picker::surface_text;
    use crate::surface::CellState;
    use crossterm::event::KeyEventKind;
    use serde_json::json;

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        }
    }

    fn queue() -> Vec<Value> {
        vec![
            json!({"qid": "q-1", "state": "queued", "text": "first queued prompt"}),
            json!({"qid": "q-2", "state": "injected", "text": "already delivered"}),
            json!({"qid": "q-3", "state": "queued", "text": "third\u{1b}[2J prompt"}),
        ]
    }

    fn tasks() -> Vec<TaskItem> {
        vec![
            TaskItem {
                id: None,
                text: "read the parser".into(),
                status: "done".into(),
                done_when: None,
                verification: Some("tests pass".into()),
            },
            TaskItem {
                id: None,
                text: "write the fix".into(),
                status: "active".into(),
                done_when: Some("regression green".into()),
                verification: None,
            },
        ]
    }

    fn review() -> ReviewSnapshot {
        ReviewSnapshot {
            verdict: "needs_work".into(),
            reason: "one check remains".into(),
            next_step: "run the check".into(),
            review_error: None,
        }
    }

    fn paint(
        cols: usize,
        rows: usize,
        inspector: &Inspector,
        glyph: GlyphTier,
        queue: &[Value],
    ) -> (String, Option<(usize, usize)>) {
        let tasks = tasks();
        let review = review();
        let data = InspectorData {
            queue,
            tasks: &tasks,
            working_notes: &[],
            review: Some(&review),
        };
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        let caret = {
            let mut surface = Surface::new(&mut buffer, cols, glyph);
            paint_inspector(
                &mut surface,
                inspector,
                data,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            )
        };
        (
            surface_text(&buffer, Rect::new(0, 0, cols, rows)).join("\n"),
            caret,
        )
    }

    #[test]
    fn queue_tab_lists_items_as_readable_rows_with_a_selection_rail() {
        let inspector = Inspector::new(InspectorTab::Queue);
        for (cols, glyph, rail) in [
            (120, GlyphTier::UnicodeSafe, '▸'),
            (60, GlyphTier::Ascii, '>'),
        ] {
            let (text, _) = paint(cols, 30, &inspector, glyph, &queue());
            assert!(text.contains("INSPECT"), "{text}");
            assert!(
                text.contains(&format!("{rail} queued    q-1  first queued prompt")),
                "{text}"
            );
            assert!(text.contains("injected  q-2  already delivered"), "{text}");
            assert!(!text.contains('\u{1b}'), "{text}");
            assert!(!text.contains("qid="), "{text}");
            if glyph == GlyphTier::Ascii {
                assert!(text.is_ascii(), "{text}");
            }
        }
    }

    #[test]
    fn tab_strip_marks_the_active_view_with_a_rail_not_only_color() {
        let inspector = Inspector::new(InspectorTab::Tasks);
        let (text, _) = paint(120, 30, &inspector, GlyphTier::Ascii, &queue());
        assert!(text.contains("> Tasks done 1 of 2"), "{text}");
        assert!(text.contains("  Queue 3"), "{text}");
        let (narrow, _) = paint(40, 20, &inspector, GlyphTier::Ascii, &queue());
        assert!(narrow.contains("> Tasks done 1 of 2 (2/7)"), "{narrow}");
        assert!(narrow.contains("Tab views"), "{narrow}");
        assert!(
            narrow.contains("verified: tests") && !narrow.contains("pa\n"),
            "{narrow}"
        );
    }

    #[test]
    fn tasks_review_context_and_debug_render_label_value_rows() {
        let mut inspector = Inspector::new(InspectorTab::Tasks);
        let (text, _) = paint(100, 30, &inspector, GlyphTier::UnicodeSafe, &[]);
        assert!(text.contains("✓ done        read the parser"), "{text}");
        assert!(text.contains("◌ active      write the fix"), "{text}");
        assert!(text.contains("done when: regression green"), "{text}");

        inspector.show(InspectorTab::Review);
        let (text, _) = paint(100, 30, &inspector, GlyphTier::Ascii, &[]);
        assert!(text.contains("Verdict           needs_work"), "{text}");
        assert!(text.contains("Next step         run the check"), "{text}");

        inspector.show(InspectorTab::Context);
        let (text, _) = paint(100, 30, &inspector, GlyphTier::Ascii, &[]);
        assert!(text.contains("Ctrl-I or run /context"), "{text}");
        inspector.context = ContextReport::Loading;
        assert!(paint(100, 30, &inspector, GlyphTier::Ascii, &[])
            .0
            .contains("Requesting"));
        inspector.context = ContextReport::Ready(
            context_rows(&json!({"events": 2, "authoritative": false, "reason": "fixture"}))
                .unwrap(),
        );
        let (text, _) = paint(100, 30, &inspector, GlyphTier::Ascii, &[]);
        assert!(text.contains("Events            2"), "{text}");
        assert!(text.contains("estimate only (not authoritative)"), "{text}");
        inspector.context = ContextReport::Failed("daemon returned an error".into());
        let (text, _) = paint(100, 30, &inspector, GlyphTier::Ascii, &[]);
        assert!(
            text.contains("Unavailable       daemon returned an error"),
            "{text}"
        );

        inspector.show(InspectorTab::Debug);
        inspector.debug = vec![("Connection".into(), "connected".into())];
        let (text, _) = paint(100, 30, &inspector, GlyphTier::Ascii, &[]);
        assert!(text.contains("Connection        connected"), "{text}");
    }

    #[test]
    fn edit_flow_prefills_text_places_the_caret_and_returns_a_send_command() {
        let queue = queue();
        let tasks = tasks();
        let data = InspectorData {
            queue: &queue,
            tasks: &tasks,
            working_notes: &[],
            review: None,
        };
        let mut inspector = Inspector::new(InspectorTab::Queue);
        assert_eq!(
            inspector.handle_key(key(KeyCode::Char('e')), data, 100, 30),
            InspectorCommand::None
        );
        let (text, caret) = paint(100, 30, &inspector, GlyphTier::Ascii, &queue);
        assert!(text.contains("EDIT q-1 > first queued prompt"), "{text}");
        assert!(text.contains("Enter save"), "{text}");
        assert!(caret.is_some());
        inspector.handle_key(key(KeyCode::Char('!')), data, 100, 30);
        assert_eq!(
            inspector.handle_key(key(KeyCode::Enter), data, 100, 30),
            InspectorCommand::SendEdit {
                qid: "q-1".into(),
                text: "first queued prompt!".into()
            }
        );
        assert!(inspector.editing.is_none());
    }

    #[test]
    fn cancel_requires_a_second_x_and_non_queued_items_are_refused_locally() {
        let queue = queue();
        let data = InspectorData {
            queue: &queue,
            tasks: &[],
            working_notes: &[],
            review: None,
        };
        let mut inspector = Inspector::new(InspectorTab::Queue);
        assert!(matches!(
            inspector.handle_key(key(KeyCode::Char('x')), data, 100, 30),
            InspectorCommand::Notice(text) if text.contains("press x again to cancel q-1")
        ));
        assert_eq!(
            inspector.handle_key(key(KeyCode::Char('x')), data, 100, 30),
            InspectorCommand::SendCancel { qid: "q-1".into() }
        );
        // Any other key disarms.
        inspector.handle_key(key(KeyCode::Char('x')), data, 100, 30);
        inspector.handle_key(key(KeyCode::Down), data, 100, 30);
        assert!(inspector.confirm_cancel.is_none());
        assert!(matches!(
            inspector.handle_key(key(KeyCode::Char('e')), data, 100, 30),
            InspectorCommand::Notice(text) if text == "q-2 is injected; only queued items can change"
        ));
        inspector.busy = Some("saving q-3".into());
        inspector.handle_key(key(KeyCode::Down), data, 100, 30);
        assert!(matches!(
            inspector.handle_key(key(KeyCode::Char('e')), data, 100, 30),
            InspectorCommand::Notice(text) if text.contains("pending")
        ));
    }

    #[test]
    fn esc_discards_an_edit_first_then_closes_and_tabs_wrap() {
        let queue = queue();
        let data = InspectorData {
            queue: &queue,
            tasks: &[],
            working_notes: &[],
            review: None,
        };
        let mut inspector = Inspector::new(InspectorTab::Queue);
        inspector.handle_key(key(KeyCode::Char('e')), data, 100, 30);
        assert!(matches!(
            inspector.handle_key(key(KeyCode::Esc), data, 100, 30),
            InspectorCommand::Notice(_)
        ));
        assert_eq!(
            inspector.handle_key(key(KeyCode::Esc), data, 100, 30),
            InspectorCommand::Close
        );
        inspector.handle_key(key(KeyCode::BackTab), data, 100, 30);
        assert_eq!(inspector.tab, InspectorTab::Debug);
        inspector.handle_key(key(KeyCode::Tab), data, 100, 30);
        assert_eq!(inspector.tab, InspectorTab::Queue);
        inspector.handle_key(key(KeyCode::Char('3')), data, 100, 30);
        assert_eq!(inspector.tab, InspectorTab::Review);
    }

    #[test]
    fn long_views_scroll_within_bounds_and_report_their_position() {
        let tasks: Vec<TaskItem> = (0..40)
            .map(|index| TaskItem {
                id: None,
                text: format!("task number {index}"),
                status: "pending".into(),
                done_when: None,
                verification: None,
            })
            .collect();
        let data = InspectorData {
            queue: &[],
            tasks: &tasks,
            working_notes: &[],
            review: None,
        };
        let mut inspector = Inspector::new(InspectorTab::Tasks);
        inspector.handle_key(key(KeyCode::End), data, 100, 24);
        let max = inspector.scroll;
        assert!(max > 0);
        inspector.handle_key(key(KeyCode::Down), data, 100, 24);
        assert_eq!(inspector.scroll, max, "scroll is bounded");
        let mut buffer = vec![vec![CellState::default(); 100]; 24];
        {
            let mut surface = Surface::new(&mut buffer, 100, GlyphTier::Ascii);
            paint_inspector(
                &mut surface,
                &inspector,
                data,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        let text = surface_text(&buffer, Rect::new(0, 0, 100, 24)).join("\n");
        assert!(text.contains("task number 39"), "{text}");
        assert!(text.contains("/40"), "{text}");
    }

    fn painted_lines(buffer: &[Vec<CellState>], cols: usize, rows: usize) -> Vec<String> {
        surface_text(buffer, Rect::new(0, 0, cols, rows))
    }

    #[test]
    fn inspector_100_column_surface_uses_one_cell_side_insets() {
        let geometry = inspector_geometry(100, 30, 1, false).expect("island fits");
        // The panel spans the full width minus the spec's one-cell island
        // inset, so the field cannot show through a wide gutter at the
        // overlay's left edge.
        assert_eq!(geometry.panel.x, 1, "{geometry:?}");
        assert_eq!(geometry.panel.right(), 99, "{geometry:?}");
    }

    #[test]
    fn inspector_island_stays_inside_the_field_viewport() {
        // A long table can use the first row but must leave notices visible.
        for (cols, rows) in [(100, 24), (80, 30), (60, 20)] {
            let Some(geometry) = inspector_geometry(cols, rows, 200, false) else {
                continue;
            };
            assert_eq!(geometry.panel.y, 0, "{cols}x{rows}: {geometry:?}");
            assert!(
                geometry.panel.bottom() <= crate::state::field_end_for_height(rows),
                "island covers the notice band at {cols}x{rows}: {:?}",
                geometry
            );
        }
    }

    #[test]
    fn inspector_island_is_opaque_over_the_field_it_covers() {
        // Fill the whole frame with transcript-like markers, then paint the
        // island: nothing inside the panel may keep the field content.
        let queue = queue();
        let inspector = Inspector::new(InspectorTab::Queue);
        let data = InspectorData {
            queue: &queue,
            tasks: &[],
            working_notes: &[],
            review: None,
        };
        let (cols, rows) = (100, 30);
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        for row in buffer.iter_mut() {
            for cell in row.iter_mut() {
                cell.content = crate::surface::CellContent::Grapheme("L".into());
            }
        }
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::Ascii);
            paint_inspector(
                &mut surface,
                &inspector,
                data,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        let geometry = inspector_geometry(cols, rows, 1, false).unwrap();
        for (y, row) in buffer
            .iter()
            .enumerate()
            .take(geometry.panel.bottom())
            .skip(geometry.panel.y)
        {
            for (x, cell) in row
                .iter()
                .enumerate()
                .take(geometry.panel.right())
                .skip(geometry.panel.x)
            {
                if let crate::surface::CellContent::Grapheme(text) = &cell.content {
                    assert_ne!(text, "L", "field marker leaked at ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn narrow_queue_table_stays_inside_the_frame_and_clips_qid_with_a_marker() {
        let queue: Vec<Value> = (0..12)
            .map(|index| {
                json!({
                    "qid": format!("q-very-long-identifier-{index}"),
                    "state": "queued",
                    "text": format!("prompt {index}"),
                })
            })
            .collect();
        let mut inspector = Inspector::new(InspectorTab::Queue);
        let data = InspectorData {
            queue: &queue,
            tasks: &[],
            working_notes: &[],
            review: None,
        };
        for _ in 0..11 {
            inspector.handle_key(key(KeyCode::Down), data, 40, 14);
        }
        let mut buffer = vec![vec![CellState::default(); 40]; 14];
        {
            let mut surface = Surface::new(&mut buffer, 40, GlyphTier::Ascii);
            paint_inspector(
                &mut surface,
                &inspector,
                data,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        for line in painted_lines(&buffer, 40, 14) {
            assert!(
                line.width() <= 40,
                "row overflows ({} chars, width {}): {line:?}",
                line.chars().count(),
                line.width()
            );
        }
        let text = painted_lines(&buffer, 40, 14).join("\n");
        // The clipped qid says it was clipped.
        assert!(text.contains("..."), "no clip marker: {text}");
        assert!(text.contains("q-very-"), "{text}");
        // Scrolling reaches the last item: windowed rows are reachable.
        assert!(text.contains("prompt 11"), "{text}");
        // The true item total is on the tab strip.
        assert!(text.contains("Queue 12"), "{text}");
    }

    #[test]
    fn queue_render_bound_reports_the_true_total() {
        let queue: Vec<Value> = (0..100)
            .map(|index| {
                json!({
                    "qid": format!("q-{index}"),
                    "state": "queued",
                    "text": format!("prompt {index}"),
                })
            })
            .collect();
        let inspector = Inspector::new(InspectorTab::Queue);
        let (text, _) = paint(100, 30, &inspector, GlyphTier::Ascii, &queue);
        assert!(text.contains("Queue 64 of 100"), "{text}");
        assert!(text.contains("showing 64 of 100 queued items"), "{text}");
    }

    #[test]
    fn selected_queue_item_counts_the_lines_it_hides() {
        let queue = vec![json!({
            "qid": "q-1",
            "state": "queued",
            "text": "word ".repeat(800),
        })];
        let inspector = Inspector::new(InspectorTab::Queue);
        let (text, _) = paint(100, 30, &inspector, GlyphTier::Ascii, &queue);
        assert!(text.contains("more lines hidden"), "{text}");
    }

    #[test]
    fn tasks_inspector_shows_working_notes_without_inflating_the_counter() {
        let inspector = Inspector::new(InspectorTab::Tasks);
        let notes = [WorkingNote {
            label: "Decision",
            text: "Keep API compatibility".into(),
        }];
        let tasks = tasks();
        for items in [&tasks[..], &[]] {
            let data = InspectorData {
                queue: &[],
                tasks: items,
                working_notes: &notes,
                review: None,
            };
            if !items.is_empty() {
                let count = tab_count(InspectorTab::Tasks, &inspector, data).unwrap();
                assert!(count.ends_with(&format!("of {}", items.len())));
            }
            let mut buffer = vec![vec![CellState::default(); 100]; 24];
            {
                let mut surface = Surface::new(&mut buffer, 100, GlyphTier::Ascii);
                paint_inspector(
                    &mut surface,
                    &inspector,
                    data,
                    &theme(),
                    &crate::color_anim::RowMotion::default(),
                );
            }
            let text = painted_lines(&buffer, 100, 24).join("\n");
            assert!(text.contains("Working notes"), "{text}");
            assert!(text.contains("Decision"), "{text}");
            assert!(text.contains("Keep API compatibility"), "{text}");
            assert!(!text.contains("has not reported tasks"), "{text}");
        }
    }

    #[test]
    fn narrow_tasks_status_column_is_clipped_not_overflowing() {
        let tasks = vec![TaskItem {
            id: None,
            text: "t".into(),
            status: "in_progress_with_a_very_long_state".into(),
            done_when: None,
            verification: None,
        }];
        let data = InspectorData {
            queue: &[],
            tasks: &tasks,
            working_notes: &[],
            review: None,
        };
        let mut buffer = vec![vec![CellState::default(); 40]; 20];
        {
            let mut surface = Surface::new(&mut buffer, 40, GlyphTier::Ascii);
            paint_inspector(
                &mut surface,
                &Inspector::new(InspectorTab::Tasks),
                data,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        for line in painted_lines(&buffer, 40, 20) {
            assert!(line.width() <= 40, "row overflows: {line:?}");
        }
        let text = painted_lines(&buffer, 40, 20).join("\n");
        assert!(text.contains("in_progr"), "{text}");
        assert!(text.contains("..."), "{text}");
    }

    fn response(id: Value, result: Option<Value>, error: Option<&str>) -> kepik_types::RpcResponse {
        kepik_types::RpcResponse {
            req_id: Some(id.clone()),
            id: None,
            result,
            error: error.map(|message| kepik_types::RpcError {
                code: "invalid".into(),
                message: message.into(),
                data: None,
            }),
            extra: Default::default(),
        }
    }

    #[test]
    fn queue_change_acks_are_correlated_and_refusals_say_the_queue_is_unchanged() {
        let mut inspector = Inspector::new(InspectorTab::Queue);
        inspector.busy = Some("saving q-1".into());
        let mut pending = Some(PendingQueueChange {
            request_id: json!(7),
            qid: "q-1".into(),
            cancel: false,
        });
        assert!(acknowledge_queue_change(
            &mut pending,
            Some(&mut inspector),
            &response(json!(8), None, None)
        )
        .is_none());
        assert!(
            acknowledge_queue_change(
                &mut pending,
                Some(&mut inspector),
                &response(json!("7"), None, None)
            )
            .is_none(),
            "ids are opaque; no string coercion"
        );
        assert!(pending.is_some());
        assert_eq!(
            acknowledge_queue_change(
                &mut pending,
                Some(&mut inspector),
                &response(
                    json!(7),
                    Some(json!({"accepted": true, "qid": "q-1"})),
                    None
                )
            )
            .map(|outcome| outcome.notice),
            Some("queue edit acknowledged for q-1".into())
        );
        assert!(pending.is_none() && inspector.busy.is_none());

        let mut pending = Some(PendingQueueChange {
            request_id: json!("c"),
            qid: "q-2".into(),
            cancel: true,
        });
        let outcome = acknowledge_queue_change(
            &mut pending,
            None,
            &response(json!("c"), None, Some("too_late")),
        )
        .unwrap();
        assert_eq!(
            outcome.notice,
            "q-2 cancel refused: already left the queue; view drops the row"
        );
        // The refusal names the row as gone: the projection may drop it.
        assert_eq!(outcome.left_queue.as_deref(), Some("q-2"));
        let mut pending = Some(PendingQueueChange {
            request_id: json!(9),
            qid: "q-4".into(),
            cancel: true,
        });
        let refused_other = acknowledge_queue_change(
            &mut pending,
            None,
            &response(json!(9), None, Some("queue frozen")),
        )
        .unwrap();
        assert_eq!(
            refused_other.left_queue, None,
            "a generic refusal does not name the row"
        );
        let mut pending = Some(PendingQueueChange {
            request_id: json!(1),
            qid: "q-3".into(),
            cancel: true,
        });
        let outcome = acknowledge_queue_change(
            &mut pending,
            None,
            &response(json!(1), Some(json!({})), None),
        )
        .unwrap();
        assert!(
            outcome.notice.contains("did not confirm"),
            "{}",
            outcome.notice
        );
    }

    #[test]
    fn debug_rows_relabel_only_the_bounded_scalar_fields() {
        let rows = debug_rows("debug: conn=connected gen=idle gate=false notice=none");
        assert_eq!(
            rows,
            vec![
                ("Connection".to_owned(), "connected".to_owned()),
                ("Turn state".to_owned(), "idle".to_owned()),
                ("Gate pending".to_owned(), "none".to_owned()),
                ("Last notice class".to_owned(), "none".to_owned()),
            ]
        );
    }

    /// Marty UX wave D5: the diagnostics tab reads "Info" (the enum stays
    /// `InspectorTab::Debug`), and the notice line accepts BOTH the new
    /// `info: ` prefix and the legacy `debug: ` prefix so an older payload
    /// still relabels. The tab label is what the island paints.
    #[test]
    fn info_tab_label_and_both_notice_prefixes_relabel() {
        assert_eq!(InspectorTab::Debug.label(), "Info");
        let info = debug_rows("info: conn=connected gen=idle gate=false notice=none");
        let legacy = debug_rows("debug: conn=connected gen=idle gate=false notice=none");
        assert_eq!(info, legacy, "both prefixes must relabel identically");
        assert!(info.iter().any(|(label, _)| label == "Connection"));
    }

    /// Marty UX wave D8: the Info tab leads with every plain fact the view
    /// holds — the daemon-reported directory in full and the retained
    /// catalog window with the same three-state percentage as the slim
    /// lane. Rows vanish when their fact is absent, the window row never
    /// invents a percentage before a request reports usage, and the
    /// "Tokens (last request)" wording is untouched.
    #[test]
    fn info_rows_show_directory_and_three_state_context_window() {
        let mut view = crate::state::ViewState::new(80, 24);
        let empty = info_detail_rows(&view);
        assert!(
            empty
                .iter()
                .all(|(label, _)| label != "Directory" && label != "Context window"),
            "an empty view must not invent rows: {empty:?}"
        );

        view.cwd = Some("/home/marty/projects/kern".to_owned());
        view.model = Some("provider/model-a".to_owned());
        view.catalog_windows
            .insert("provider/model-a".to_owned(), 200_000);

        let unused = info_detail_rows(&view);
        assert!(unused.contains(&(
            "Directory".to_owned(),
            "/home/marty/projects/kern".to_owned()
        )));
        assert!(unused.contains(&(
            "Model catalog window".to_owned(),
            "200000 tokens — model listing only; request limit not verified".to_owned()
        )));

        view.usage_in = Some(46_000);
        view.usage_out = Some(1_200);
        view.usage_requests = Some(1);
        // F6a4 — the percentage comes from the CURRENT request's observation
        // and the window frozen for it, not from the legacy usage aggregate.
        view.context_observation = Some(crate::state::ContextObservation {
            input_tokens: 40_000,
            cache_read_input_tokens: Some(6_000),
            cache_creation_input_tokens: None,
            output_tokens: Some(1_200),
            context_window: Some(200_000),
        });
        let used = info_detail_rows(&view);
        assert!(used.contains(&(
            "Context window".to_owned(),
            "200000 tokens — 23% used by the last request".to_owned()
        )));
        assert!(
            used.contains(&(
                "Context (last request)".to_owned(),
                "40000 input, 6000 cache read, 1200 output — provider-reported input/cache; output is shown for reference, not counted in ctx".to_owned()
            )),
            "the reported cache dimensions must be labelled plainly: {used:?}"
        );
        assert!(
            used.iter().any(|(label, _)| label == "Legacy usage sample"),
            "the old aggregate stays clearly separate from request context: {used:?}"
        );

        // A reported input with no trustworthy window for that request shows
        // the honest unknown, never the model-only picker limit.
        view.context_observation = Some(crate::state::ContextObservation {
            input_tokens: 40_000,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
            output_tokens: None,
            context_window: None,
        });
        let unknown_window = info_detail_rows(&view);
        assert!(unknown_window.contains(&(
            "Context window".to_owned(),
            "unknown for the last request".to_owned()
        )));

        view.context_observation = None;
        view.catalog_windows.clear();
        let unknown = info_detail_rows(&view);
        assert!(
            unknown.iter().all(|(label, _)| label != "Context window"),
            "no request and no catalog window means no window row, never a guess: {unknown:?}"
        );
    }

    #[test]
    fn shortcuts_toggle_and_slash_commands_only_open() {
        let mut slot = None;
        toggle_tab(&mut slot, InspectorTab::Tasks);
        assert_eq!(slot.as_ref().map(|i| i.tab), Some(InspectorTab::Tasks));
        toggle_tab(&mut slot, InspectorTab::Review);
        assert_eq!(slot.as_ref().map(|i| i.tab), Some(InspectorTab::Review));
        toggle_tab(&mut slot, InspectorTab::Review);
        assert!(slot.is_none());
        open_tab(&mut slot, InspectorTab::Queue);
        open_tab(&mut slot, InspectorTab::Queue);
        assert_eq!(slot.as_ref().map(|i| i.tab), Some(InspectorTab::Queue));
    }

    #[test]
    fn tiny_terminal_falls_back_to_one_band_without_panicking() {
        let inspector = Inspector::new(InspectorTab::Queue);
        let (text, caret) = paint(22, 9, &inspector, GlyphTier::Ascii, &queue());
        assert!(text.contains("Queue"), "{text}");
        assert!(caret.is_none());
    }

    // ---- w28-tui-chrome-stall: the approval deadline fact ----

    /// The row is a read-only truth: the exact reported seconds, or `–`. The
    /// daemon's compiled-in default is never substituted for an observation.
    #[test]
    fn approval_timeout_row_reports_only_what_the_client_holds() {
        assert_eq!(approval_timeout_value(Some(300)), "300s");
        assert_eq!(approval_timeout_value(None), "–");
        let view = crate::state::ViewState::new(80, 24);
        let rows = info_detail_rows(&view);
        assert!(
            rows.contains(&("Approval timeout".to_owned(), "–".to_owned())),
            "an unreported deadline must read as a dash: {rows:?}"
        );
        assert!(
            !rows.iter().any(|(label, value)| {
                label == "Approval timeout" && value != "–" && value != "300s"
            }),
            "an invented deadline reached the Info tab: {rows:?}"
        );
    }

    /// A supplied capabilities policy surfaces without depending on whether a
    /// gate happens to be open (the app closes Info while a gate is pending).
    #[test]
    fn approval_timeout_row_follows_the_reported_capabilities_policy() {
        let view = crate::state::ViewState::new(80, 24);
        for seconds in [5, 300, 3661, 86_400, u64::MAX] {
            let rows = info_detail_rows_with_timeout(&view, Some(seconds));
            assert!(rows.contains(&("Approval timeout".to_owned(), format!("{seconds}s"),)));
        }
        assert!(info_detail_rows(&view).contains(&("Approval timeout".to_owned(), "–".to_owned(),)));
    }

    // ── Selection-pair inks on selected queue rows (spec §2) ────────────────

    #[test]
    fn selected_queue_row_remaps_every_tone_to_the_selection_ink() {
        let inspector = Inspector::new(InspectorTab::Queue);
        let theme = theme();
        let (cols, rows) = (100, 30);
        let queue = queue();
        let tasks = tasks();
        let review = review();
        let data = InspectorData {
            queue: &queue,
            tasks: &tasks,
            working_notes: &[],
            review: Some(&review),
        };
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::Ascii);
            paint_inspector(
                &mut surface,
                &inspector,
                data,
                &theme,
                &crate::color_anim::RowMotion::default(),
            );
        }
        let lines = surface_text(&buffer, Rect::new(0, 0, cols, rows));
        let y = lines
            .iter()
            .position(|line| line.contains("> queued"))
            .expect("selected queue row");
        let geometry = inspector_geometry(cols, rows, 3, false).expect("island geometry");
        // Every inked piece on the selected row — the state word, the qid,
        // the text — rides the secondary container's sanctioned ink (rank 5
        // selection swap); field tones measured below the contrast floor are
        // never kept on the fill.
        for cell in buffer[y]
            .iter()
            .take(geometry.list.right())
            .skip(geometry.list.x)
        {
            if matches!(&cell.content, crate::surface::CellContent::Grapheme(t) if t != " ") {
                assert_eq!(
                    cell.style.fg,
                    theme.on_secondary_container,
                    "row {y} keeps a field tone on the selection fill:\n{}",
                    lines.join("\n")
                );
            }
        }
    }

    #[test]
    fn long_inspector_values_wrap_in_a_cell_aligned_column_and_scroll_to_the_tail() {
        let mut inspector = Inspector::new(InspectorTab::Debug);
        let value = format!("{} tail", "界".repeat(130));
        inspector.debug = vec![
            ("資料".into(), value.clone()),
            ("End".into(), "done".into()),
        ];
        let data = InspectorData {
            queue: &[],
            tasks: &[],
            working_notes: &[],
            review: None,
        };
        let (cols, rows) = (40, 14);
        let width = list_width(cols, rows);
        let column = label_column("資料".width(), width);
        let content = content_rows(&inspector, data, width, GlyphTier::UnicodeSafe);
        assert!(content.len() > 3, "long value should wrap: {content:?}");
        let (end, wrapped) = content.split_last().unwrap();
        assert_eq!(end.pieces[1].text, "done");
        assert_eq!(
            wrapped
                .iter()
                .map(|row| row.pieces[1].text.as_str())
                .collect::<String>()
                .replace(' ', ""),
            value.replace(' ', ""),
            "wrapping must preserve the whole value"
        );
        for row in &content {
            assert_eq!(row.pieces[0].text.width(), column, "{row:?}");
            assert!(
                row.pieces
                    .iter()
                    .map(|piece| piece.text.width())
                    .sum::<usize>()
                    <= width,
                "{row:?}"
            );
        }
        for _ in 0..content.len() {
            inspector.handle_key(key(KeyCode::Down), data, cols, rows);
        }
        let (text, _) = paint(cols, rows, &inspector, GlyphTier::UnicodeSafe, &[]);
        assert!(text.contains("tail") && text.contains("done"), "{text}");
    }

    #[test]
    fn absent_inspector_fields_do_not_invent_values() {
        let queue = [json!({"text": "reported text"})];
        let review = ReviewSnapshot {
            verdict: "pass".into(),
            reason: "  ".into(),
            next_step: "next".into(),
            review_error: None,
        };
        let data = InspectorData {
            queue: &queue,
            tasks: &[],
            working_notes: &[],
            review: Some(&review),
        };
        let mut inspector = Inspector::new(InspectorTab::Queue);
        let rendered = |inspector: &Inspector| {
            content_rows(inspector, data, 60, GlyphTier::Ascii)
                .iter()
                .flat_map(|row| {
                    row.pieces
                        .iter()
                        .map(|piece| piece.text.as_str())
                        .chain(["\n"])
                })
                .collect::<String>()
        };
        assert!(rendered(&inspector).contains("unknown  no qid  reported text"));
        inspector.show(InspectorTab::Review);
        let text = rendered(&inspector);
        assert!(text.contains("Reason            (empty)"), "{text}");
        assert!(!text.contains("Review error"), "{text}");
        inspector.show(InspectorTab::Context);
        let report =
            context_rows(&json!({"events": 0, "authoritative": null, "reason": " "})).unwrap();
        assert_eq!(report, [("Events".to_owned(), "0".to_owned())]);
        assert_eq!(
            context_rows(&json!({"events": null})),
            Err("daemon returned no bounded fields".into())
        );
    }

    #[test]
    fn long_field_labels_grow_the_shared_column_instead_of_clipping() {
        let mut inspector = Inspector::new(InspectorTab::Context);
        inspector.context = ContextReport::Ready(
            context_rows(&json!({"events": 2, "assistant_messages": 1})).unwrap(),
        );
        let theme = theme();
        let (cols, rows) = (100, 30);
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::UnicodeSafe);
            let data = InspectorData {
                queue: &[],
                tasks: &[],
                working_notes: &[],
                review: None,
            };
            paint_inspector(
                &mut surface,
                &inspector,
                data,
                &theme,
                &crate::color_anim::RowMotion::default(),
            );
        }
        let lines = surface_text(&buffer, Rect::new(0, 0, cols, rows));
        // The 18-character label prints whole in a 92-cell row: the column
        // grew past the old fixed cap instead of clipping, and the live
        // glyph tier paints a Unicode ellipsis only when it truly clips.
        let label_line = lines
            .iter()
            .find(|line| line.contains("Assistant messages"))
            .expect("assistant label row");
        assert!(
            label_line.contains("Assistant messages 1"),
            "long label clipped early: {label_line:?}"
        );
        let events_line = lines
            .iter()
            .find(|line| line.contains("Events"))
            .expect("events row");
        // Both rows share the grown column: their values start at the same
        // cell offset inside the line.
        let value_of = |line: &str, needle: &str| line.find(needle).unwrap() + needle.len() - 1;
        assert_eq!(
            value_of(label_line, "Assistant messages 1"),
            value_of(events_line, "Events             2"),
            "values are not aligned:\n{label_line:?}\n{events_line:?}"
        );
    }

    /// M3 Expressive rank 4 (emphasized typography): the selected queue row
    /// swaps regular->bold at the SAME size — the highest-leverage Expressive
    /// type move. Every painted cell of the selected row carries the bold
    /// weight, not just the pieces that were already bold.
    #[test]
    fn selected_queue_row_is_emphasized_bold_at_the_same_size() {
        let inspector = Inspector::new(InspectorTab::Queue);
        let tasks = tasks();
        let review = review();
        let queue = queue();
        let data = InspectorData {
            queue: &queue,
            tasks: &tasks,
            working_notes: &[],
            review: Some(&review),
        };
        let cols = 120;
        let rows = 30;
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::UnicodeSafe);
            paint_inspector(
                &mut surface,
                &inspector,
                data,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        // The selected row is the one carrying the secondary-container fill
        // (M3 Expressive rank 5: the unified selected-row swap).
        let theme = theme();
        let selected_row = buffer
            .iter()
            .find(|row| {
                row.iter()
                    .any(|cell| cell.style.bg == theme.secondary_container)
                    && row
                        .iter()
                        .filter_map(|cell| match &cell.content {
                            crate::surface::CellContent::Grapheme(text) => Some(text.as_str()),
                            crate::surface::CellContent::Continuation => None,
                        })
                        .collect::<String>()
                        .contains("first queued prompt")
            })
            .expect("selected queue row painted");
        let painted: Vec<_> = selected_row
            .iter()
            .filter(|cell| {
                // Scope to the selected row's own fill — the island border
                // rail shares the physical row but not the selection surface.
                cell.style.bg == theme.secondary_container
                    && matches!(&cell.content, crate::surface::CellContent::Grapheme(text) if !text.trim().is_empty())
            })
            .collect();
        assert!(!painted.is_empty(), "selected row has no painted cells");
        for cell in painted {
            assert!(
                cell.style.bold,
                "selected queue cell not emphasized bold: {:?}",
                cell.content
            );
        }
    }

    #[test]
    fn swarm_tab_switches_by_number_key_and_renders_empty_and_populated_states() {
        let data = InspectorData {
            queue: &[],
            tasks: &[],
            working_notes: &[],
            review: None,
        };
        let mut inspector = Inspector::new(InspectorTab::Queue);
        inspector.handle_key(key(KeyCode::Char('5')), data, 100, 30);
        assert_eq!(inspector.tab, InspectorTab::Swarm);
        let (empty_text, _) = paint(80, 24, &inspector, GlyphTier::Ascii, &[]);
        assert!(
            empty_text.contains("No sub-agents reported in this session."),
            "{empty_text}"
        );
        inspector.handle_key(key(KeyCode::Char('6')), data, 100, 30);
        assert_eq!(inspector.tab, InspectorTab::Reasoning);
        inspector.handle_key(key(KeyCode::Char('7')), data, 100, 30);
        assert_eq!(inspector.tab, InspectorTab::Debug);

        // Twelve running agents: each keeps its name, state and last tool.
        let names = [
            "Joy", "Clara", "Milo", "Ines", "Theo", "Nora", "Hugo", "Lea", "Adam", "Zoe", "Paul",
            "Emma",
        ];
        let agents = names.iter().enumerate().map(|(n, name)| SwarmAgentView {
            handle: format!("sub_{n}"),
            name: Some((*name).into()),
            depth: 1,
            task: "Compare the two storage formats and list every difference".into(),
            model: "vendor/a-rather-long-model-name".into(),
            status: "running".into(),
            step_n: 3,
            active_tool: Some("mcp_call".into()),
            child_session_id: Some(format!("20261230-{n:04}")),
            ..Default::default()
        });
        let twelve = SwarmView {
            agents: agents.collect(),
            total_spawns: 12,
            ..Default::default()
        };
        for width in [28, 40, 80] {
            let rows = swarm_rows(&twelve, width, GlyphTier::UnicodeSafe);
            let rows: Vec<String> = rows
                .iter()
                .map(|row| row.pieces.iter().map(|piece| piece.text.as_str()).collect())
                .collect();
            for (n, name) in names.iter().enumerate() {
                let head = format!("running {name} (sub_{n})");
                assert_eq!(
                    rows.iter().filter(|r| r.contains(&head)).count(),
                    1,
                    "{rows:#?}"
                );
            }
            let all = rows
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(all.matches("last tool External tool").count(), 12, "{all}");
            assert!(!all.contains("mcp_call"));
            assert!(rows.iter().all(|row| row.width() <= width), "{rows:#?}");
        }

        // Fallback band at tiny height also formats Swarm cleanly.
        let mut tiny = Inspector::new(InspectorTab::Swarm);
        tiny.swarm = SwarmView {
            agents: vec![SwarmAgentView {
                handle: "scout-tiny".into(),
                name: None,
                parent_handle: None,
                depth: 1,
                task: "scan".into(),
                objective: None,
                deliverable: None,
                model: "gpt-6.2-sol".into(),
                status: "running".into(),
                terminal: false,
                terminal_reason: None,
                step_n: 2,
                step_cap: Some(10),
                tokens_used: 500,
                token_cap: Some(10_000),
                max_depth: Some(2),
                max_children: Some(4),
                mode: None,
                child_session_id: None,
                active_tool: None,
                message: None,
                blackboard_hits: None,
                leases: vec![SwarmLeaseView {
                    handle: "scout-tiny".into(),
                    prefix: "crates/kepik-tui".into(),
                    paths: vec![],
                    access_mode: TerritoryAccessMode::ReadOnly,
                    issued_seq: 1,
                    active: true,
                    release_reason: None,
                }],
                steers: vec![],
                report: None,
            }],
            total_spawns: 1,
            total_steers: 0,
            total_reports: 0,
            omitted_agents: 0,
        };
        let (fallback_text, _) = paint(30, 7, &tiny, GlyphTier::Ascii, &[]);
        assert!(fallback_text.contains("Swarm"), "{fallback_text}");
        assert!(fallback_text.is_ascii(), "{fallback_text}");
    }
}

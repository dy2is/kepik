//! Approval / ask gate as a focused L3 tonal island.
//!
//! The daemon owns the gate: this module holds a copy of the projected
//! `PendingGate` plus purely local cursor state (preview scroll, focused
//! option, checked options, free-text draft). It never sends RPCs. Keys are
//! translated into a [`GateKey`] outcome and `app` routes a
//! [`GateAction`] through the existing first-answer-wins delivery path.
//!
//! The transcript keeps one compact record of the gate (description and
//! status); the preview, options, and controls are painted only here, so a
//! fact is never painted twice.
//!
//! The preview parses through the one shared diff parser
//! ([`crate::diff_view`]), so the approval preview and the transcript card
//! can never disagree about hunk structure, counts, or signs; diff rows wash
//! with the load-validated diff roles (spec §6.4), and action chips render
//! as keycap chips on the chip wash.

use crate::capability::GlyphTier;
use crate::diff_view::{clip_cells, looks_like_unified_diff, parse_unified_diff, wrap_cells};
use crate::input::GateAction;
use crate::markdown::wrap_prose_text;
use crate::picker::{island_frame, island_styles, island_width, layout_tier, IslandRung};
use crate::surface::{
    centered_island, layout_text, paint_row, structural_glyph, CellContent, CellState, CellStyle,
    Rect, Surface,
};
use crate::theme::Theme;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use kepik_types::{GateKind, PendingGate};
use std::cell::Cell;
use unicode_width::UnicodeWidthStr;

/// Wide terminals keep the island readable instead of stretching rows.
const GATE_MAX_WIDTH: usize = 96;
/// The longest full action row (multiple-choice Ask) occupies 48 cells.
const CHIPS_FULL_MIN_WIDTH: usize = 48;
/// Below this width, keep the submit and dismiss hints instead of clipping.
const MULTI_CHIPS_COMPACT_MIN_WIDTH: usize = 34;
const MAX_DESCRIPTION_ROWS: usize = 4;
/// Preview lines kept for painting; the rest is reported as hidden.
const MAX_PREVIEW_LINES: usize = 400;
/// Visual rows one ask option may occupy before the remainder is counted.
const MAX_ASK_LABEL_ROWS: usize = 6;
pub(crate) const MAX_ANSWER_CHARS: usize = 2000;
/// `q` never leaves a gate the daemon is waiting on.
const GATE_OPEN_NOTICE: &str = "pending gate is still open; resolve it before detaching";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GateModal {
    pub(crate) gate: PendingGate,
    /// First visible content row (approval: description + preview; ask:
    /// option window follow).
    pub(crate) scroll: usize,
    /// Largest valid preview scroll start, refreshed by every paint so
    /// Home/End and arrow scrolling stay accurate when wrapping changes the
    /// row count with terminal width. `0` means "not painted yet".
    pub(crate) scroll_max: Cell<Option<usize>>,
    /// Focused ask row; `options.len()` is the free-text row.
    pub(crate) cursor: usize,
    pub(crate) checked: Vec<bool>,
    pub(crate) editing: bool,
    pub(crate) text: String,
    /// Free-text caret as a character index into `text`.
    pub(crate) caret: usize,
    /// A decision is in flight; set by `app` from its delivery state.
    pub(crate) sending: bool,
    /// Daemon-reported approval timeout policy, not a remaining duration.
    /// Unknown on the current wire; the app must supply a capabilities fact.
    pub(crate) approval_timeout_s: Option<u64>,
    /// Capture policy resolved at modal creation; no timers are started here.
    pub(crate) deterministic: bool,
    /// Gate-local feedback (blocked-quit, Enter-never-allows, editor
    /// validation). Painted on the notice band below the island even though
    /// daemon notices stay queued while the gate owns the screen.
    pub(crate) notice: Option<&'static str>,
    pub(crate) scope_key: Option<String>,
    pub(crate) scope_label: Option<String>,
}

impl GateModal {
    pub(crate) fn new(gate: PendingGate) -> Self {
        let editing = gate.kind == GateKind::Ask && gate.options.is_empty();
        Self {
            checked: vec![false; gate.options.len()],
            gate,
            scroll: 0,
            scroll_max: Cell::new(None),
            cursor: 0,
            editing,
            text: String::new(),
            caret: 0,
            sending: false,
            approval_timeout_s: None,
            deterministic: crate::motion::MotionPolicy::resolve(false).deterministic(),
            notice: None,
            scope_key: None,
            scope_label: None,
        }
    }

    pub(crate) fn has_allow_similar_scope(&self) -> bool {
        self.scope_key
            .as_deref()
            .is_some_and(|value| !value.is_empty())
            || self
                .scope_label
                .as_deref()
                .is_some_and(|value| !value.is_empty())
    }

    fn free_row(&self) -> usize {
        self.gate.options.len()
    }

    pub(crate) fn is_editing(&self) -> bool {
        self.editing
    }

    /// Bounded, single-line free text. Controls (including pasted newlines)
    /// become spaces; nothing is ever silently truncated mid-answer beyond
    /// the hard cap. Insertion happens at the caret, which then advances.
    pub(crate) fn insert_text(&mut self, text: &str) {
        for character in text.chars() {
            if self.text_len() >= MAX_ANSWER_CHARS {
                break;
            }
            let character = if character.is_control() {
                ' '
            } else {
                character
            };
            let at = self.caret_byte_index();
            self.text.insert(at, character);
            self.caret += 1;
        }
    }

    fn text_len(&self) -> usize {
        self.text.chars().count()
    }

    fn caret_byte_index(&self) -> usize {
        self.text
            .char_indices()
            .nth(self.caret)
            .map_or(self.text.len(), |(index, _)| index)
    }

    /// Remove the character before the caret (Backspace) or at it (Delete).
    fn remove_at(&mut self, before: bool) {
        let index = if before {
            self.caret.saturating_sub(1)
        } else {
            self.caret
        };
        if index < self.text_len() {
            let at = self.caret_byte_index_at(index);
            self.text.remove(at);
            if before {
                self.caret -= 1;
            }
        }
    }

    fn caret_byte_index_at(&self, char_index: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_index)
            .map_or(self.text.len(), |(index, _)| index)
    }

    /// Move the caret in characters, clamped to the draft.
    fn move_caret(&mut self, delta: isize) {
        let len = self.text_len() as isize;
        self.caret = (self.caret as isize + delta).clamp(0, len.max(0)) as usize;
    }
}

/// Keep the modal in step with the reducer's pending gate. The same gate
/// (kind, id, session) keeps its local cursor state; any other gate starts
/// fresh, and no gate closes the modal.
pub(crate) fn sync(slot: &mut Option<GateModal>, gate: Option<&PendingGate>) {
    match (slot.as_mut(), gate) {
        (_, None) => *slot = None,
        (Some(modal), Some(gate))
            if modal.gate.kind == gate.kind
                && modal.gate.gate_id == gate.gate_id
                && modal.gate.session_id == gate.session_id =>
        {
            if modal.gate.options.len() != gate.options.len() {
                modal.checked = vec![false; gate.options.len()];
                modal.cursor = 0;
            }
            modal.gate = gate.clone();
        }
        (_, Some(gate)) => *slot = Some(GateModal::new(gate.clone())),
    }
}

pub(crate) fn sync_with_scope(
    slot: &mut Option<GateModal>,
    gate: Option<&PendingGate>,
    scope_key: Option<&str>,
    scope_label: Option<&str>,
) {
    sync(slot, gate);
    if let Some(modal) = slot.as_mut() {
        modal.scope_key = scope_key.map(str::to_owned);
        modal.scope_label = scope_label.map(str::to_owned);
    }
}

/// The configured duration is a policy, not a countdown. It is absent for
/// Ask gates, unknown policy, and deterministic captures.
fn approval_timeout_hint(modal: &GateModal) -> Option<String> {
    if modal.deterministic || modal.gate.kind != GateKind::Approval {
        return None;
    }
    modal
        .approval_timeout_s
        .map(|seconds| format!("Timeout policy: {seconds}s"))
}

/// What a key did to the modal. `Send` is the only outcome that leaves the
/// client; `app` applies the read-only and duplicate-delivery guards.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GateKey {
    Ignored,
    Changed,
    Send(GateAction),
    Notice(&'static str),
}

/// Rank 8 (8a.2): which keycap a keypress presses, if any. ONLY a decision
/// key animates — a navigation key or free-text character must never move
/// the island (input latency is sacred). A key that produced a notice (e.g.
/// Enter never allows, or a refused digit) does not press: nothing was
/// dispatched, so nothing should claim it was.
pub(crate) fn press_kind_for(key: KeyEvent, outcome: &GateKey) -> Option<PressKind> {
    if !matches!(outcome, GateKey::Send(_)) {
        return None;
    }
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    Some(match key.code {
        KeyCode::Char('y' | 'a') if plain => PressKind::Allow,
        KeyCode::Char('n') if plain => PressKind::Default,
        KeyCode::Esc => PressKind::Esc,
        // Ask: a digit, Space, or Enter dispatches an answer.
        KeyCode::Char(c) if plain && c.is_ascii_digit() => PressKind::Ask,
        KeyCode::Char(' ') | KeyCode::Enter => PressKind::Ask,
        _ => return None,
    })
}

pub(crate) fn handle_key(modal: &mut GateModal, key: KeyEvent) -> GateKey {
    if key.kind == KeyEventKind::Release {
        return GateKey::Ignored;
    }
    // Every new keypress clears stale local feedback; a key that produces a
    // notice stores it again below so the band always reflects the last act.
    modal.notice = None;
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    if !modal.is_editing() {
        if let Some(motion) = crate::scroll::Scroll::key(key.code) {
            navigate(modal, motion);
            return GateKey::Changed;
        }
    }
    let outcome = match modal.gate.kind {
        GateKind::Approval => approval_key(modal, key, plain),
        GateKind::Ask if modal.editing => editor_key(modal, key, plain),
        GateKind::Ask => ask_key(modal, key, plain),
    };
    if let GateKey::Notice(notice) = &outcome {
        modal.notice = Some(notice);
    }
    outcome
}

fn approval_key(modal: &GateModal, key: KeyEvent, plain: bool) -> GateKey {
    match key.code {
        KeyCode::Char('y') if plain => GateKey::Send(GateAction::Allow),
        KeyCode::Char('a') if plain => {
            if modal.has_allow_similar_scope() {
                GateKey::Send(GateAction::AllowSimilar)
            } else {
                GateKey::Send(GateAction::AllowFamily)
            }
        }
        KeyCode::Char('n') if plain => GateKey::Send(GateAction::Deny),
        KeyCode::Esc => GateKey::Send(GateAction::Deny),
        KeyCode::Enter => GateKey::Notice("Enter never allows; press y to allow once or n to deny"),
        KeyCode::Char('q') if plain => GateKey::Notice(GATE_OPEN_NOTICE),
        _ => GateKey::Ignored,
    }
}

pub(crate) fn navigate(modal: &mut GateModal, motion: crate::scroll::Scroll) {
    use crate::scroll::Scroll;
    use crate::sessions::PickerNavigation as Nav;
    modal.notice = None;
    match modal.gate.kind {
        GateKind::Approval => {
            // A painted zero means the whole preview fits. Only fall back to
            // the logical line count before the first paint.
            let bound = modal
                .scroll_max
                .get()
                .unwrap_or_else(|| preview_line_count(&modal.gate).saturating_sub(1));
            modal.scroll = motion.position(modal.scroll, bound + 1, 8);
        }
        GateKind::Ask => {
            let rows = modal.free_row() + 1;
            modal.cursor = match motion {
                Scroll::Key(Nav::Up) => (modal.cursor + rows - 1) % rows,
                Scroll::Key(Nav::Down) => (modal.cursor + 1) % rows,
                _ => motion.position(modal.cursor, rows, 8),
            };
        }
    }
}

fn ask_key(modal: &mut GateModal, key: KeyEvent, plain: bool) -> GateKey {
    match key.code {
        KeyCode::Tab => {
            modal.cursor = (modal.cursor + 1) % (modal.free_row() + 1);
            GateKey::Changed
        }
        KeyCode::Esc => GateKey::Send(GateAction::Dismiss),
        KeyCode::Char('q') if plain => GateKey::Notice(GATE_OPEN_NOTICE),
        KeyCode::Char(c) if plain && c.is_ascii_digit() => {
            let Some(index) = crate::input::ask_option_index(c, modal.gate.options.len()) else {
                return GateKey::Notice("choose a displayed option; answer not sent");
            };
            if modal.gate.multiple {
                modal.checked[index] = !modal.checked[index];
                modal.cursor = index;
                GateKey::Changed
            } else {
                GateKey::Send(GateAction::Answer {
                    index,
                    text: modal.gate.options[index].clone(),
                })
            }
        }
        KeyCode::Char(' ') if plain => {
            if modal.cursor == modal.free_row() {
                modal.editing = true;
            } else if modal.gate.multiple {
                modal.checked[modal.cursor] = !modal.checked[modal.cursor];
            } else {
                return GateKey::Notice("one answer only: Enter picks the focused option");
            }
            GateKey::Changed
        }
        KeyCode::Enter => {
            if modal.cursor == modal.free_row() {
                modal.editing = true;
                return GateKey::Changed;
            }
            if modal.gate.multiple {
                let mut indices: Vec<usize> = modal
                    .checked
                    .iter()
                    .enumerate()
                    .filter_map(|(index, checked)| checked.then_some(index))
                    .collect();
                if indices.is_empty() {
                    indices.push(modal.cursor);
                }
                let labels = indices
                    .iter()
                    .map(|index| modal.gate.options[*index].clone())
                    .collect();
                GateKey::Send(GateAction::Choose { indices, labels })
            } else {
                GateKey::Send(GateAction::Answer {
                    index: modal.cursor,
                    text: modal.gate.options[modal.cursor].clone(),
                })
            }
        }
        _ => GateKey::Ignored,
    }
}

fn editor_key(modal: &mut GateModal, key: KeyEvent, plain: bool) -> GateKey {
    match key.code {
        KeyCode::Esc => {
            if modal.gate.options.is_empty() {
                // No options to return to: Esc is an honest dismissal.
                GateKey::Send(GateAction::Dismiss)
            } else {
                modal.editing = false;
                GateKey::Changed
            }
        }
        KeyCode::Enter => {
            let answer = modal.text.trim();
            if answer.is_empty() {
                GateKey::Notice("type an answer first; nothing was sent")
            } else {
                GateKey::Send(GateAction::Text(answer.to_owned()))
            }
        }
        KeyCode::Backspace => {
            modal.remove_at(true);
            GateKey::Changed
        }
        KeyCode::Delete => {
            modal.remove_at(false);
            GateKey::Changed
        }
        KeyCode::Left => {
            modal.move_caret(-1);
            GateKey::Changed
        }
        KeyCode::Right => {
            modal.move_caret(1);
            GateKey::Changed
        }
        KeyCode::Home => {
            modal.caret = 0;
            GateKey::Changed
        }
        KeyCode::End => {
            modal.caret = modal.text_len();
            GateKey::Changed
        }
        KeyCode::Char(c) if plain || key.modifiers == KeyModifiers::SHIFT => {
            modal.insert_text(&c.to_string());
            GateKey::Changed
        }
        _ => GateKey::Ignored,
    }
}

// ── Preview formatting ───────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    /// Command or prose preview (primary ink: the literal command).
    Plain,
    File,
    Hunk,
    Add,
    AddContinued,
    Remove,
    RemoveContinued,
    Context,
    Meta,
}

/// One parsed preview line: text, tone, and the 1-based source-line span it
/// represents (a `---`/`+++` pair becomes one `FILE` line spanning both).
/// `stats` carries the file headline's `(adds, removes)` while the row is
/// the unwrapped `FILE` header, so the paint can tint `+A`/`-D` without
/// re-parsing the text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewLine {
    text: String,
    tone: Tone,
    first_line: usize,
    last_line: usize,
    stats: Option<(usize, usize)>,
}

/// A wrapped, bounded view of the approval preview with true totals. Every
/// row fits the island interior; rows and source lines held back by the
/// window, the parse cap, or the width are reported, never dropped silently.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PreviewView {
    rows: Vec<PreviewLine>,
    /// True number of lines in the daemon payload, even beyond the cap.
    total_lines: usize,
    /// Last source line represented in `rows` (0 when nothing was parsed).
    kept_lines: usize,
    /// True when source lines beyond the parse cap were not parsed.
    capped: bool,
}

/// Preview lines with tones, built on the one shared diff parser
/// ([`parse_unified_diff`]), so the gate preview and the transcript card can
/// never disagree about hunk structure, counts, or signs. Metadata the
/// parser folds into the file header (`diff --git`, `index`) is not painted,
/// exactly like the card; every content line keeps its `+`/`-` sign, so
/// monochrome terminals lose nothing but the tint. Output rows stop at
/// [`MAX_PREVIEW_LINES`]; `preview_view` reports the true remainder.
fn preview_lines(preview: &str, glyph: GlyphTier) -> Vec<PreviewLine> {
    let plain = |(index, line): (usize, &str)| PreviewLine {
        text: line.to_owned(),
        tone: Tone::Plain,
        first_line: index + 1,
        last_line: index + 1,
        stats: None,
    };
    if !looks_like_unified_diff(preview) {
        return preview
            .lines()
            .take(MAX_PREVIEW_LINES)
            .enumerate()
            .map(plain)
            .collect();
    }
    let diff = parse_unified_diff(preview);
    let mut out: Vec<PreviewLine> = Vec::new();
    'files: for file in &diff.files {
        if let Some((first, last)) = file.source_span {
            if out.len() >= MAX_PREVIEW_LINES {
                break 'files;
            }
            out.push(PreviewLine {
                text: format!(
                    "FILE {}  +{} -{}",
                    file.display_path(glyph),
                    file.additions,
                    file.deletions
                ),
                tone: Tone::File,
                first_line: first,
                last_line: last,
                stats: Some((file.additions, file.deletions)),
            });
        }
        for hunk in &file.hunks {
            if out.len() >= MAX_PREVIEW_LINES {
                break 'files;
            }
            if hunk.source > 0 {
                let header = format!(
                    "@@ -{},{} +{},{} @@",
                    hunk.old_start.unwrap_or(0),
                    hunk.old_len,
                    hunk.new_start.unwrap_or(0),
                    hunk.new_len
                );
                let text = if hunk.section.is_empty() {
                    header
                } else {
                    format!("{header} {}", hunk.section)
                };
                out.push(PreviewLine {
                    text,
                    tone: Tone::Hunk,
                    first_line: hunk.source,
                    last_line: hunk.source,
                    stats: None,
                });
            }
            for line in &hunk.lines {
                if out.len() >= MAX_PREVIEW_LINES {
                    break 'files;
                }
                let sign = match line.kind {
                    crate::diff_view::DiffLineKind::Add => '+',
                    crate::diff_view::DiffLineKind::Remove => '-',
                    crate::diff_view::DiffLineKind::Context => ' ',
                    crate::diff_view::DiffLineKind::NoNewline => '\\',
                };
                let tone = match line.kind {
                    crate::diff_view::DiffLineKind::Add => Tone::Add,
                    crate::diff_view::DiffLineKind::Remove => Tone::Remove,
                    crate::diff_view::DiffLineKind::Context => Tone::Context,
                    crate::diff_view::DiffLineKind::NoNewline => Tone::Meta,
                };
                out.push(PreviewLine {
                    text: format!("{sign}{}", line.text),
                    tone,
                    first_line: line.source,
                    last_line: line.source,
                    stats: None,
                });
            }
        }
    }
    out
}

/// Wrap the parsed preview to the interior width on grapheme boundaries so a
/// long command or diff line is never silently clipped at the panel edge.
fn preview_view(preview: &str, width: usize, glyph: GlyphTier) -> PreviewView {
    let total_lines = preview.lines().count();
    let lines = preview_lines(preview, glyph);
    let kept_lines = lines.last().map_or(0, |line| line.last_line);
    let capped = kept_lines < total_lines;
    let mut rows = Vec::new();
    for line in lines {
        let wrapped = if line.tone == Tone::Plain {
            wrap_prose_text(&line.text, width, true)
        } else {
            wrap_cells(&line.text, width)
        };
        // The tinted-stats headline exists only while the header occupies
        // one row; a wrapped header still paints whole, as plain text.
        let stats = line.stats.filter(|_| wrapped.len() == 1);
        for (index, text) in wrapped.into_iter().enumerate() {
            rows.push(PreviewLine {
                text,
                tone: match (line.tone, index) {
                    (Tone::Add, 1..) => Tone::AddContinued,
                    (Tone::Remove, 1..) => Tone::RemoveContinued,
                    (tone, _) => tone,
                },
                first_line: line.first_line,
                last_line: line.last_line,
                stats,
            });
        }
    }
    PreviewView {
        rows,
        total_lines,
        kept_lines,
        capped,
    }
}

fn preview_line_count(gate: &PendingGate) -> usize {
    gate.preview.as_deref().map_or(0, |preview| {
        preview_lines(preview, GlyphTier::UnicodeSafe).len()
    })
}

// ── Ask body layout ──────────────────────────────────────────────────────────

/// One painted row of the ask body. An option label wraps onto continuation
/// rows instead of clipping; `owner` is the option index and
/// `options.len()` is the free-text row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AskVisualRow {
    owner: usize,
    /// Painted text with a two-cell head: rail placeholder + space, then
    /// the check box and number (options) or the pencil glyph (free row).
    text: String,
    /// True on a muted `… +N more` marker under a label held back by the
    /// per-option row budget.
    note: bool,
    /// Rank 8 (8a.3): `(start, len)` of the number keycap inside `text` —
    /// the optional cells that wear the tertiary container. `(0, 0)` on
    /// continuation rows, the free-text row, and note rows.
    keycap_len: (usize, usize),
}

/// The ask body laid out for the island interior. Every option's first row
/// carries the rail placeholder and its number; continuation lines are
/// indented to the same measure; rows held back by [`MAX_ASK_LABEL_ROWS`]
/// are counted on a muted marker row, so a long label is wrapped and
/// counted, never clipped silently (spec §6.6).
fn ask_layout(modal: &GateModal, width: usize, glyph: GlyphTier) -> Vec<AskVisualRow> {
    let width = width.max(1);
    let ellipsis = structural_glyph(glyph, '…', '~');
    let pencil = structural_glyph(glyph, '✎', '+');
    let mut rows = Vec::new();
    for (index, option) in modal.gate.options.iter().enumerate() {
        let check = if !modal.gate.multiple {
            ""
        } else if modal.checked.get(index).copied().unwrap_or(false) {
            "[x] "
        } else {
            "[ ] "
        };
        let head = format!("  {check}{}. ", index + 1);
        // Rank 8 (8a.3): the number (and only the number) wears the tertiary
        // keycap; it starts after the two-cell rail placeholder and the
        // optional three-cell check box.
        let keycap_start = 2 + check.width();
        let keycap_len = (index + 1).to_string().len();
        let label_width = width.saturating_sub(head.width()).max(1);
        let mut lines = wrap_prose_text(option, label_width, false);
        let more = lines.len().saturating_sub(MAX_ASK_LABEL_ROWS);
        lines.truncate(MAX_ASK_LABEL_ROWS);
        for (offset, line) in lines.into_iter().enumerate() {
            let text = if offset == 0 {
                format!("{head}{line}")
            } else {
                format!("{}{line}", " ".repeat(head.width()))
            };
            rows.push(AskVisualRow {
                owner: index,
                text,
                note: false,
                keycap_len: if offset == 0 {
                    (keycap_start, keycap_len)
                } else {
                    (0, 0)
                },
            });
        }
        if more > 0 {
            rows.push(AskVisualRow {
                owner: index,
                text: format!("{}{ellipsis} +{more} more", " ".repeat(head.width())),
                note: true,
                keycap_len: (0, 0),
            });
        }
    }
    // The free-text row is always the last body row.
    let text = if modal.editing {
        let caret = structural_glyph(glyph, '▏', '_');
        format!("  {pencil} {}{caret}", modal.text)
    } else if modal.text.is_empty() {
        format!("  {pencil} write your own answer")
    } else {
        format!("  {pencil} {}", modal.text)
    };
    rows.push(AskVisualRow {
        owner: modal.gate.options.len(),
        text,
        note: false,
        keycap_len: (0, 0),
    });
    rows
}

// ── Geometry ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GateGeometry {
    pub(crate) panel: Rect,
    /// Reserved description rows above the body (ask gate). `0` when the
    /// description flows inside the scrollable body instead (approval).
    pub(crate) description_rows: usize,
    /// Body rows (approval: description + preview window; ask: option rows).
    pub(crate) body_rows: usize,
}

fn panel_width(cols: usize) -> usize {
    island_width(layout_tier(cols), cols, GATE_MAX_WIDTH)
}

/// The island stays above the notice band and the composer dock so the
/// delivery notice and the suspended draft are never covered.
///
/// `description_len` reserves pinned description rows (ask gate). `0` means
/// there is no separate description block and the body is the only flowing
/// region (approval: the scroll window covers description and preview).
pub(crate) fn gate_geometry(
    cols: usize,
    rows: usize,
    description_len: usize,
    body_len: usize,
) -> Option<GateGeometry> {
    let has_body = body_len > 0;
    let has_description = description_len > 0;
    // Border×2, title, meta row (session short-ID and family), chips row,
    // and — when a body exists — the seam above it and the truncation seam
    // above the chips; a pinned description adds its own seam.
    let chrome = 5 + usize::from(has_body) * 2 + usize::from(has_description);
    let description = description_len.clamp(1, MAX_DESCRIPTION_ROWS);
    let desired = chrome + usize::from(has_description) * description + body_len;
    // The island lives strictly inside the transcript field viewport, above
    // the notice band, the composer and status lane, keeping
    // gate-local notices, status facts and the suspended draft visible.
    let available = crate::state::field_height(rows);
    let width_probe = centered_island(cols, rows.max(8), panel_width(cols), 3, 0)?;
    let height = desired.min(available);
    if height < chrome + 1 {
        return None;
    }
    let field_top = crate::state::FIELD_TOP;
    let y = field_top + (available - height) / 3;
    let panel = Rect::new(width_probe.x, y, width_probe.w, height);
    let interior_rows = panel.h.saturating_sub(chrome);
    let minimum_rows = usize::from(has_description) + usize::from(has_body);
    if interior_rows < minimum_rows.max(1) {
        return None;
    }
    let description_rows = if has_description {
        description
            .min(interior_rows.saturating_sub(usize::from(has_body)))
            .max(1)
    } else {
        0
    };
    let body_rows = if has_body {
        (interior_rows - description_rows).min(body_len).max(1)
    } else {
        0
    };
    Some(GateGeometry {
        panel,
        description_rows,
        body_rows,
    })
}

// ── Painting ─────────────────────────────────────────────────────────────────

/// Rank 8: which decision keycap a press belongs to. Presentation-only — it
/// never enters the projection or the wire; it only decides which static
/// keycap wears the Press state layer while the press spring is high.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PressKind {
    /// `[y] allow` / `[a]` family.
    Allow,
    /// `[n] deny` (the safe default).
    Default,
    /// `[Esc] deny` / `[Esc] back` / `[Esc] dismiss`.
    Esc,
    /// Ask number/Space/Enter keycaps.
    Ask,
}

/// Rank 8 presentation-only facts for one gate frame. EVERY field is client
/// state derived by the app (springs, LUTs, capability); the modal itself
/// keeps mirroring the projection instantly and keys dispatch at t=0, so
/// animation can never gate input or content. The default (all zeros) paints
/// the exact legacy bytes — the deterministic / motion-off path.
#[derive(Clone, Debug, Default)]
pub(crate) struct GatePresentation {
    /// Vertical slide offset in rows (0 = final position). The island's
    /// content translates — it is never faded, retyped, or shimmered.
    pub(crate) offset_rows: usize,
    /// Cell-native press fact: the corners squish rounded -> square and the
    /// focused ask row's fill insets one cell per side. A discrete cell
    /// change, because a sub-cell spring bounce is invisible.
    pub(crate) pressed: bool,
    /// Which keycap the press belongs to (painted with its Press layer).
    pub(crate) pressed_key: Option<PressKind>,
    /// The pressed keycap's precomputed Press-layer fill.
    pub(crate) pressed_fill: Option<crossterm::style::Color>,
    /// Rank 8 (8a.4): the focused ask row's fill blend from the rank-5/6
    /// effects crossfade over `SurfaceId::Gate`. `None` keeps the static
    /// selection voice; deterministic mode snaps to the exact selection
    /// endpoint, so the static paint is byte-identical.
    pub(crate) ask_focus: Option<crate::color_anim::RowStyle>,
    /// Static button-emphasis roles. `None` derives them from the theme
    /// (unit-test path); the renderer passes the LUT store's capability-
    /// quantized roles.
    pub(crate) chips: Option<crate::color_anim::GateChipRoles>,
}

impl GatePresentation {
    /// The static button-emphasis roles for this frame: the passed LUT roles
    /// when available, otherwise derived from the theme with the same
    /// contrast discipline (a failing pair falls back to the chip wash).
    fn chip_roles(&self, theme: &Theme) -> crate::color_anim::GateChipRoles {
        self.chips
            .unwrap_or_else(|| crate::color_anim::GateChipRoles::from_theme(theme))
    }
}

/// Rank 8 (8b): the resolution ghost the renderer paints for ~120ms after a
/// gate resolves. It reads ONLY the projected record's outcome — never the
/// local action — so the exit can never claim an outcome the daemon did not
/// confirm. Carries no keys: the daemon is no longer waiting.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GateExit {
    pub(crate) kind: GateKind,
    pub(crate) description: String,
    pub(crate) outcome: crate::tool_grouping::Outcome,
    /// Rail ink blend 0 -> 1 over the pending-voice -> outcome-tone LUT
    /// (0 when the LUT store is empty or the pair failed validation, in
    /// which case the static outcome ink paints).
    pub(crate) voice_blend: f64,
    /// The live gate's pinned description rows, captured at close so the ghost
    /// reuses the SAME island geometry (8b: same rung and geometry).
    pub(crate) description_rows: usize,
    /// The live gate's body rows (approval: description + preview; ask: option
    /// rows), captured at close for geometry continuity.
    pub(crate) body_rows: usize,
}

impl GateExit {
    /// The outcome word the ghost paints beside its glyph. Never success
    /// language for refused/timeout/cancelled/uncertain outcomes.
    pub(crate) fn word(&self) -> &'static str {
        use crate::tool_grouping::Outcome;
        match (&self.kind, self.outcome) {
            (GateKind::Approval, Outcome::Ok) => "ALLOWED",
            (GateKind::Approval, Outcome::Refused | Outcome::Stopped) => "DENIED",
            (GateKind::Approval, Outcome::Timeout) => "TIMED OUT",
            (GateKind::Ask, Outcome::Ok) => "ANSWERED",
            (GateKind::Ask, Outcome::Refused | Outcome::Stopped) => "DISMISSED",
            (GateKind::Ask, Outcome::Timeout) => "TIMED OUT",
            // Failed / Uncertain / Running never ghost: `GateExit::new`
            // refuses them, so these arms only keep the match total.
            (GateKind::Approval | GateKind::Ask, _) => "RESOLVED",
        }
    }

    /// Only a CONFIRMED outcome may ghost. Uncertain (the record is missing
    /// or unreadable) and Running (not resolved) drop instantly: motion never
    /// lies.
    pub(crate) fn new(
        kind: GateKind,
        description: String,
        outcome: crate::tool_grouping::Outcome,
        description_rows: usize,
        body_rows: usize,
    ) -> Option<Self> {
        use crate::tool_grouping::Outcome;
        if matches!(
            outcome,
            Outcome::Uncertain | Outcome::Running | Outcome::Failed
        ) {
            return None;
        }
        Some(Self {
            kind,
            description,
            outcome,
            voice_blend: 0.0,
            description_rows,
            body_rows,
        })
    }

    /// Capture the ghost from the gate that just closed, reusing the LIVE
    /// island layout ([`gate_layout`]) so the exit never jumps between the last
    /// interactive frame and the ghost (8b: same rung and geometry). A tiny
    /// terminal that cannot host the live island falls back to a minimal body.
    pub(crate) fn capture(
        modal: &GateModal,
        cols: usize,
        rows: usize,
        glyph: GlyphTier,
        outcome: crate::tool_grouping::Outcome,
    ) -> Option<Self> {
        let (description_rows, body_rows) = gate_layout(modal, cols, rows, glyph)
            .map(|geometry| (geometry.description_rows, geometry.body_rows))
            .unwrap_or((0, 1));
        Self::new(
            modal.gate.kind.clone(),
            modal.gate.description.clone(),
            outcome,
            description_rows,
            body_rows,
        )
    }

    /// Rank 8 (8b): the pending rail voice the ghost eases FROM — the SINGLE
    /// source shared by the app's LUT lookup and the renderer's `exit_rail_from`,
    /// keyed exactly like the LUT store (raw theme colors, never the
    /// capability-quantized chip roles). Approval: warning. Ask: tertiary.
    pub(crate) fn pending_voice(kind: GateKind, theme: &Theme) -> crossterm::style::Color {
        match kind {
            GateKind::Approval => theme.warning,
            GateKind::Ask => theme.tertiary,
        }
    }
}

struct Styles {
    base: CellStyle,
    muted: CellStyle,
    title: CellStyle,
    /// Rail ink beside the title: warning for approvals, accent for asks.
    rail: CellStyle,
    /// Literal command preview ink (spec §6.5: the command shows in primary).
    command: CellStyle,
    border: CellStyle,
    selected: CellStyle,
    hunk: CellStyle,
    file: CellStyle,
    /// Added/removed rows wash with the load-validated diff roles; the wash
    /// is the row background, the sign rides its ink (spec §6.4).
    add_wash: CellStyle,
    remove_wash: CellStyle,
    /// The `+`/`-` sign cell ink on its wash (bold, spec §6.4).
    add_ink: CellStyle,
    remove_ink: CellStyle,
    /// `+N` in the diff-added ink, `-N` in the diff-removed ink, on the
    /// island fill (file-header stat tinting, spec §6.4).
    add_stat: CellStyle,
    remove_stat: CellStyle,
    /// The semantic action word beside a keycap (island base ink).
    chip_text: CellStyle,
    /// Rank 8: `[Esc] deny` is tertiary TEXT — no fill (8a.3).
    tertiary_text: CellStyle,
    /// Rank 8 static button emphasis (8a.3): the safe default (`[n]` deny),
    /// the tonal allow key, and the ask number keycaps.
    default_key: CellStyle,
    allow_key: CellStyle,
    ask_key: CellStyle,
}

impl Styles {
    /// The static keycap style for one semantic role. `[Esc] deny` is not a
    /// keycap: it is tertiary TEXT (no fill), so it rides `chip_text` with
    /// the tertiary ink the caller sets.
    fn keycap(&self, role: PressKind) -> CellStyle {
        match role {
            PressKind::Allow => self.allow_key,
            PressKind::Default => self.default_key,
            PressKind::Ask => self.ask_key,
            PressKind::Esc => self.tertiary_text,
        }
    }
}

fn styles(theme: &Theme, kind: &GateKind, presentation: &GatePresentation) -> Styles {
    let chrome = island_styles(theme, IslandRung::Element);
    let style = |fg: crossterm::style::Color| CellStyle {
        fg,
        bg: chrome.fill,
        ..CellStyle::default()
    };
    let chips = presentation.chip_roles(theme);
    Styles {
        base: chrome.base,
        muted: chrome.muted,
        // Title ink is high-emphasis on the element fill; warning and accent
        // are measured failures as title ink (4.26/4.28:1). The gate's voice
        // lives in the rail beside the title and in the words themselves.
        title: CellStyle {
            bold: true,
            ..chrome.base
        },
        // The warning rail marks the approval title (spec §6.5); the ask
        // gate wears the rank-4 TERTIARY accent (8a.3) instead of the legacy
        // accent, so the third voice is distinct from primary (actions) and
        // secondary (the one selection voice).
        rail: CellStyle {
            bold: true,
            ..style(match kind {
                GateKind::Approval => theme.warning,
                GateKind::Ask => chips.tertiary_text,
            })
        },
        command: style(theme.primary),
        border: chrome.border,
        selected: chrome.selected,
        hunk: style(theme.diff_hunk),
        file: CellStyle {
            bold: true,
            ..chrome.base
        },
        add_wash: CellStyle {
            fg: theme.on_surface,
            bg: theme.diff_added_wash,
            ..CellStyle::default()
        },
        remove_wash: CellStyle {
            fg: theme.on_surface,
            bg: theme.diff_removed_wash,
            ..CellStyle::default()
        },
        add_ink: CellStyle {
            bold: true,
            fg: theme.diff_added_ink,
            bg: theme.diff_added_wash,
            ..CellStyle::default()
        },
        remove_ink: CellStyle {
            bold: true,
            fg: theme.diff_removed_ink,
            bg: theme.diff_removed_wash,
            ..CellStyle::default()
        },
        add_stat: style(theme.diff_added_ink),
        remove_stat: style(theme.diff_removed_ink),
        // Rank 8 (8a.3): static button emphasis — the SAFE DEFAULT (`[n]`
        // deny) takes the one filled primary moment, `[y] allow` the tonal
        // secondary container, `[Esc] deny` tertiary text, ask keycaps the
        // tertiary container. A pair that missed its floor already fell back
        // to the chip wash at load.
        default_key: CellStyle {
            bold: true,
            fg: chips.default_key.ink,
            bg: chips.default_key.fill,
            ..CellStyle::default()
        },
        allow_key: CellStyle {
            bold: true,
            fg: chips.allow_key.ink,
            bg: chips.allow_key.fill,
            ..CellStyle::default()
        },
        ask_key: CellStyle {
            bold: true,
            fg: chips.ask_key.ink,
            bg: chips.ask_key.fill,
            ..CellStyle::default()
        },
        chip_text: style(theme.on_surface),
        tertiary_text: CellStyle {
            bold: true,
            ..style(chips.tertiary_text)
        },
    }
}

/// Rows of a description, broken between words. With `exact` every character
/// stays, because an approval can quote the command itself.
fn wrap_rows(text: &str, width: usize, style: CellStyle, exact: bool) -> Vec<Vec<CellState>> {
    let text = if exact { text } else { text.trim() };
    let text = wrap_prose_text(text, width, exact).join("\n");
    let mut rows = layout_text([(text.as_str(), style)], width, true, None).rows;
    while rows.len() > 1 && rows.last().is_some_and(Vec::is_empty) {
        rows.pop();
    }
    rows
}

fn paint_cells(surface: &mut Surface<'_>, x: usize, y: usize, width: usize, cells: &[CellState]) {
    if let Some(row) = surface.row_mut(y) {
        let end = x.saturating_add(width).min(row.len());
        if x >= end {
            return;
        }
        let mut count = cells.len().min(end - x);
        // Never leave a wide grapheme's lead cell without its continuation.
        while count > 0
            && count < cells.len()
            && cells[count].content == crate::surface::CellContent::Continuation
        {
            count -= 1;
        }
        paint_row(&mut row[x..end], 0, &cells[..count]);
    }
}

/// Chips name the key and the semantic action. `Enter` never allows; `n` is
/// the default answer and says so. `a always` is deliberately not offered:
/// neither the wire nor local state advertises a policy-persistence
/// capability, so promising "always" would invent a daemon fact (spec §6.5,
/// D8). The `a` key still sends the allow-family action if a future daemon
/// honours it, but it is not advertised.
///
/// Rank 8 (8a.3): every keycap carries its semantic role, so the paint can
/// give the safe default the filled primary moment, allow the tonal
/// secondary container, and the ask number keys the tertiary container.
fn chip_runs(
    modal: &GateModal,
    width: usize,
    glyph: GlyphTier,
) -> Vec<(&'static str, bool, PressKind)> {
    use PressKind::{Allow, Ask, Default, Esc};
    let full = width >= CHIPS_FULL_MIN_WIDTH;
    let (seam, wide_seam) = match glyph {
        GlyphTier::Ascii => (" - ", "  -  "),
        GlyphTier::UnicodeSafe => (" · ", "  ·  "),
    };
    match (&modal.gate.kind, modal.editing) {
        (GateKind::Approval, _) if full => vec![
            ("[y]", true, Allow),
            (" allow", false, Allow),
            (wide_seam, false, Allow),
            ("[n]", true, Default),
            (" deny (default)", false, Default),
            (wide_seam, false, Default),
            ("[Esc]", true, Esc),
            (" deny", false, Esc),
        ],
        (GateKind::Approval, _) => vec![
            ("[y]", true, Allow),
            (" allow", false, Allow),
            (seam, false, Allow),
            ("[n/Esc]", true, Default),
            (" deny", false, Default),
        ],
        (GateKind::Ask, true) => vec![
            ("[Enter]", true, Ask),
            (" send", false, Ask),
            (seam, false, Ask),
            ("[Esc]", true, Esc),
            (editor_escape_label(modal), false, Esc),
        ],
        (GateKind::Ask, false) if modal.gate.multiple && full => vec![
            ("[Space]", true, Ask),
            (" check", false, Ask),
            (wide_seam, false, Ask),
            ("[Enter]", true, Ask),
            (" send", false, Ask),
            (wide_seam, false, Ask),
            ("[Esc]", true, Esc),
            (" dismiss", false, Esc),
        ],
        (GateKind::Ask, false) if modal.gate.multiple && width >= MULTI_CHIPS_COMPACT_MIN_WIDTH => {
            vec![
                ("[Space]", true, Ask),
                (" mark ", false, Ask),
                ("[Enter]", true, Ask),
                (" OK ", false, Ask),
                ("[Esc]", true, Esc),
                (" skip", false, Esc),
            ]
        }
        (GateKind::Ask, false) => vec![
            (if full { "[1-9/Enter]" } else { "[Enter]" }, true, Ask),
            (
                if modal.gate.multiple {
                    " send"
                } else {
                    " choose"
                },
                false,
                Ask,
            ),
            (if full { wide_seam } else { seam }, false, Ask),
            ("[Esc]", true, Esc),
            (" dismiss", false, Esc),
        ],
    }
}

fn editor_escape_label(modal: &GateModal) -> &'static str {
    if modal.gate.options.is_empty() {
        " dismiss"
    } else {
        " back"
    }
}

fn window_start(focus: usize, rows: usize, total: usize) -> usize {
    if total <= rows {
        return 0;
    }
    focus
        .saturating_sub(rows / 2)
        .min(total.saturating_sub(rows))
}

/// Right-aligned truncation fact for the seam under the body. Candidates
/// shrink with the available width so the true totals survive on the
/// narrowest island; the label itself is never silently clipped. When the
/// parse cap held source lines back, the cap itself is stated (`cap 400`),
/// never a capped count presented as the whole (spec §6.5).
fn truncation_label(
    view: &PreviewView,
    description_rows: usize,
    start: usize,
    end_row: usize,
    width: usize,
    glyph: GlyphTier,
) -> String {
    let rows_total = view.rows.len() + description_rows;
    let shown_rows = end_row - start;
    let hidden_rows = rows_total - shown_rows;
    let total = view.total_lines;
    // The preview-line span actually visible in the window. `start`/`end_row`
    // index the combined content (description rows first); map them onto the
    // preview rows, which carry the source line numbers.
    let preview_start = start.saturating_sub(description_rows);
    let preview_end = end_row
        .saturating_sub(description_rows)
        .min(view.rows.len());
    let visible_preview: &[PreviewLine] = if preview_start < preview_end {
        &view.rows[preview_start..preview_end]
    } else {
        &[]
    };
    let first_line = visible_preview.first().map_or(1, |line| line.first_line);
    let last_line = visible_preview.last().map_or(1, |line| line.last_line);
    let cap = MAX_PREVIEW_LINES;
    let seam = structural_glyph(glyph, '·', '-');
    let candidates: Vec<String> = if view.capped {
        // Source beyond the parse cap exists and no key can reach it: say
        // that with the true line total and the cap that caused it.
        vec![
            format!(
                " preview lines {first_line}-{last_line} of {total} (cap {cap}) {seam} Up/Down scroll "
            ),
            format!(" lines {first_line}-{last_line}/{total} {seam} cap {cap} "),
            format!(" {first_line}-{last_line}/{total} {seam} cap {cap} "),
            format!(" {last_line}/{total} cap {cap} "),
        ]
    } else if visible_preview.is_empty() {
        // The window sits inside the wrapped description.
        let a = start + 1;
        let b = end_row;
        vec![
            format!(" description rows {a}-{b} of {rows_total} {seam} {hidden_rows} rows hidden {seam} Up/Down scroll "),
            format!(" description {a}-{b}/{description_rows} {seam} {hidden_rows} hidden "),
            format!(" {a}-{b}/{description_rows} hidden "),
            format!(" {b}/{description_rows} hidden "),
        ]
    } else if view.total_lines <= 1 {
        // A single wrapped command: display rows are the honest unit.
        let first_row = start + 1;
        vec![
            format!(" preview rows {first_row}-{end_row} of {rows_total} {seam} {hidden_rows} rows hidden {seam} Up/Down scroll "),
            format!(" rows {first_row}-{end_row}/{rows_total} {seam} hidden {seam} Up/Down "),
            format!(" {first_row}-{end_row}/{rows_total} {seam} hidden "),
            format!(" {first_row}-{end_row}/{rows_total} hidden "),
            format!(" {end_row}/{rows_total} hidden "),
        ]
    } else {
        vec![
            format!(" preview lines {first_line}-{last_line} of {total} {seam} {hidden_rows} rows hidden {seam} Up/Down scroll "),
            format!(" lines {first_line}-{last_line}/{total} {seam} {hidden_rows} hidden {seam} Up/Down "),
            format!(" {first_line}-{last_line}/{total} {seam} {hidden_rows} hidden "),
            format!(" {first_line}-{last_line}/{total} hidden "),
            format!(" {last_line}/{total} hidden "),
        ]
    };
    candidates
        .into_iter()
        .find(|label| label.chars().count() <= width)
        .unwrap_or_else(|| clip_cells(&format!(" {last_line}/{total} hidden "), width, glyph))
}

/// The geometry this gate paints with right now, derived from the live
/// terminal size and the modal's own content. Shared by `paint_gate` and the
/// rect-clearing regression test so the painted island and the asserted rect
/// can never drift apart.
pub(crate) fn gate_layout(
    modal: &GateModal,
    cols: usize,
    rows: usize,
    glyph: GlyphTier,
) -> Option<GateGeometry> {
    let interior_width = centered_island(cols, rows.max(8), panel_width(cols), 3, 0)
        .map_or(panel_width(cols).saturating_sub(2), |probe| {
            probe.w.saturating_sub(2)
        });
    // Same wrap helper as `paint_gate`, so the geometry counts can never
    // drift from the painted rows (styles do not affect row counts).
    let description_len = wrap_rows(
        &modal.gate.description,
        interior_width,
        CellStyle::default(),
        modal.gate.kind == GateKind::Approval,
    )
    .len();
    // Approval: the description flows inside the scrollable body, ahead of
    // the preview, so Up/Down/Home/End address both (spec §6.5). Ask: the
    // description stays pinned above the wrapped option rows.
    let (pinned_description, body_len) = match modal.gate.kind {
        GateKind::Approval => {
            let view = modal
                .gate
                .preview
                .as_deref()
                .filter(|preview| !preview.trim().is_empty())
                .map(|preview| preview_view(preview, interior_width, glyph))
                .unwrap_or_default();
            (0, description_len + view.rows.len())
        }
        GateKind::Ask => (
            description_len,
            ask_layout(modal, interior_width, glyph).len(),
        ),
    };
    gate_geometry(cols, rows, pinned_description, body_len)
}

/// Paint the gate island with the default (legacy / deterministic) static
/// presentation: final position, rounded corners, no press, static roles.
/// The app calls [`paint_gate_presented`] with this frame's motion facts;
/// this wrapper is the static-paint path the unit tests pin.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn paint_gate(surface: &mut Surface<'_>, modal: &GateModal, theme: &Theme) {
    paint_gate_presented(surface, modal, theme, &GatePresentation::default());
}

/// Paint the gate island with this frame's presentation facts (rank 8).
/// The slide translates the ISLAND RECT only — its content paints at full
/// contrast from frame 0 and keys dispatch at t=0 (`app` reads the modal,
/// never the animation). The press is a discrete cell change (corner squish,
/// ask-row fill inset, keycap Press layer), because a sub-cell spring bounce
/// would be invisible. Everything painted here is chrome and geometry: no
/// content cell is ever faded, retyped, or shimmered.
pub(crate) fn paint_gate_presented(
    surface: &mut Surface<'_>,
    modal: &GateModal,
    theme: &Theme,
    presentation: &GatePresentation,
) {
    let cols = surface.width();
    let rows = surface.height();
    let glyph = surface.glyph();
    let style = styles(theme, &modal.gate.kind, presentation);
    // The island the geometry will actually produce can be narrower than the
    // preferred width on mid-size terminals; lay content out for that width
    // so nothing is painted wider than the panel and then clipped.
    let interior_width = centered_island(cols, rows.max(8), panel_width(cols), 3, 0)
        .map_or(panel_width(cols).saturating_sub(2), |probe| {
            probe.w.saturating_sub(2)
        });
    let description = wrap_rows(
        &modal.gate.description,
        interior_width,
        style.base,
        modal.gate.kind == GateKind::Approval,
    );
    let view = modal
        .gate
        .preview
        .as_deref()
        .filter(|preview| !preview.trim().is_empty() && modal.gate.kind == GateKind::Approval)
        .map(|preview| preview_view(preview, interior_width, glyph))
        .unwrap_or_default();
    // Ask: the option rows are laid out here; approval previews flow inside
    // the scrollable body handled below.
    let ask_rows = match modal.gate.kind {
        GateKind::Ask => ask_layout(modal, interior_width, glyph),
        _ => Vec::new(),
    };
    // The geometry comes from the same helper the rect-clearing test uses,
    // so the painted island and the asserted rect can never drift apart.
    let Some(geometry) = gate_layout(modal, cols, rows, glyph) else {
        paint_gate_fallback(surface, modal, theme);
        return;
    };
    // Rank 8 (8a.1): the entry slide translates the island DOWNWARD by the
    // presentation offset and lets it rise into its final place. The offset
    // is clamped to the field slack so the island bottom never crosses the
    // status lane (`rows - STATUS_ROWS - DOCK_ROWS`), preserving the
    // `gate_geometry` invariant at every spring sample. Slack 0 -> no slide.
    // Content inside the rect is unaffected: position only, full contrast.
    let bottom_limit = crate::state::field_end_for_height(rows);
    let slack = bottom_limit.saturating_sub(geometry.panel.bottom());
    let offset = presentation.offset_rows.min(slack);
    let panel = Rect::new(
        geometry.panel.x,
        geometry.panel.y.saturating_add(offset),
        geometry.panel.w,
        geometry.panel.h,
    );
    // Make the island opaque over the field beneath it: every cell of the
    // rect — corners and edges included — is blanked before any content is
    // painted, so no transcript ink survives inside the island at any width
    // or glyph tier.
    surface.fill(panel, style.base);
    // L3 vocabulary (spec §4): the gate island draws a closed frame with
    // rounded corners in the Unicode tier, `+-+-` in ASCII. Rank 8 (8a.2):
    // while the press spring is high the corners SQUISH to square — a
    // discrete cell change, the only press tell visible at cell granularity
    // (a sub-cell spring bounce is invisible). The ASCII tier already draws
    // `+`, so the squish is a designed no-op there and the keycap Press
    // layer + ask-row inset carry the fact.
    island_frame(surface, panel, style.border, !presentation.pressed);
    let interior = panel.inset(1, 1);
    let mut y = interior.y;

    // Title row: clear the full interior row first, then the warning rail
    // beside the "APPROVAL" title (the gate's voice lives in the rail;
    // warning/accent are measured failures as title ink on the element
    // fill). Nothing from the field may survive on this row.
    surface.fill(Rect::new(interior.x, y, interior.w, 1), style.base);
    let rail = structural_glyph(glyph, '┃', '|').to_string();
    surface.text(interior.x, y, 1, &rail, style.rail);
    let title = match modal.gate.kind {
        GateKind::Approval => "APPROVAL",
        GateKind::Ask => "QUESTION",
    };
    surface.text(
        interior.x + 1,
        y,
        interior.w.saturating_sub(1),
        title,
        style.title,
    );
    let detail = match modal.gate.kind {
        GateKind::Approval => "decision required",
        GateKind::Ask if modal.gate.options.is_empty() => "free-text answer",
        GateKind::Ask if modal.gate.multiple => "choose one or more",
        GateKind::Ask => "choose one",
    };
    // Rank D28 (w28-tui-chrome-stall): when this client holds the daemon's
    // approval deadline, its caption takes the title row's right end. The row
    // is width-guarded below, so a narrow terminal drops the caption instead
    // of overflowing the island, and the static role word stands in when the
    // policy is unknown or the caption cannot fit. Omitted entirely under
    // deterministic capture: PTY snapshots stay byte-identical.
    let caption = approval_timeout_hint(modal).unwrap_or_else(|| detail.to_owned());
    let caption = if caption.width() + title.len() + 3 <= interior.w {
        caption
    } else if detail.width() + title.len() + 3 <= interior.w {
        detail.to_owned()
    } else {
        String::new()
    };
    let caption_width = caption.width();
    if caption_width > 0 {
        surface.text(
            interior.right() - caption_width,
            y,
            caption_width,
            &caption,
            style.muted,
        );
    }
    y += 1;

    // Meta row: the session this gate belongs to and, for approvals, the
    // action family the daemon itself keys rules by (the head of its
    // description). Facts the island already holds — nothing invented.
    let seam = structural_glyph(glyph, '·', '-');
    let short_session = crate::sessions::shortened_session_id(&modal.gate.session_id);
    let meta = match modal.gate.kind {
        GateKind::Approval => {
            let head: String = modal
                .gate
                .description
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            format!("family {head} {seam} session {short_session}")
        }
        GateKind::Ask => format!("session {short_session}"),
    };
    surface.text(
        interior.x,
        y,
        interior.w,
        &clip_cells(&meta, interior.w, glyph),
        style.muted,
    );
    y += 1;

    // Exact action description, wrapped; overflow is marked, never hidden.
    for (index, cells) in description
        .iter()
        .take(geometry.description_rows)
        .enumerate()
    {
        paint_cells(surface, interior.x, y, interior.w, cells);
        if index + 1 == geometry.description_rows && description.len() > geometry.description_rows {
            let more = structural_glyph(glyph, '…', '~').to_string();
            surface.text(interior.right() - 1, y, 1, &more, style.muted);
        }
        y += 1;
    }

    if geometry.body_rows > 0 {
        match modal.gate.kind {
            GateKind::Approval => {
                surface.seam(interior, y, style.border);
                y += 1;
                // One scroll window over description rows followed by
                // preview rows; the seam under the body carries the
                // truncation fact with the true totals.
                let combined_len = description.len() + view.rows.len();
                let max_start = combined_len.saturating_sub(geometry.body_rows);
                modal.scroll_max.set(Some(max_start));
                let start = modal.scroll.min(max_start);
                let end_row = (start + geometry.body_rows).min(combined_len);
                for offset in 0..geometry.body_rows.min(combined_len - start) {
                    let row = start + offset;
                    if row < description.len() {
                        paint_cells(
                            surface,
                            interior.x,
                            y + offset,
                            interior.w,
                            &description[row],
                        );
                    } else {
                        paint_preview_row(
                            surface,
                            interior,
                            y + offset,
                            &view.rows[row - description.len()],
                            &style,
                        );
                    }
                }
                y += geometry.body_rows;
                // A hidden remainder is stated on the seam itself, so live
                // Allow controls never sit under a silently clipped preview.
                surface.seam(interior, y, style.border);
                let hidden = view.capped || end_row < combined_len || start > 0;
                if hidden && end_row > start {
                    let label = truncation_label(
                        &view,
                        description.len(),
                        start,
                        end_row,
                        interior.w,
                        glyph,
                    );
                    let width = label.chars().count().min(interior.w);
                    surface.text(interior.right() - width, y, width, &label, style.muted);
                }
            }
            GateKind::Ask => {
                surface.seam(interior, y, style.border);
                y += 1;
                let total = ask_rows.len();
                let focus_row = ask_rows
                    .iter()
                    .position(|row| row.owner == modal.cursor.min(ask_rows.len().saturating_sub(1)))
                    .unwrap_or(0);
                let start = window_start(focus_row, geometry.body_rows, total);
                for offset in 0..geometry.body_rows.min(total - start) {
                    paint_ask_row(
                        surface,
                        modal,
                        &ask_rows[start + offset],
                        interior,
                        y + offset,
                        &AskRowPaint {
                            style: &style,
                            glyph,
                            presentation,
                        },
                    );
                }
                y += geometry.body_rows;
                surface.seam(interior, y, style.border);
                // The indicator counts logical rows (options + free text),
                // the window may hold wrapped continuations of one option.
                let total_options = modal.gate.options.len() + 1;
                if total > geometry.body_rows {
                    let label = format!(" {}/{total_options} ", modal.cursor + 1);
                    let width = label.chars().count().min(interior.w);
                    surface.text(interior.right() - width, y, width, &label, style.muted);
                }
            }
        }
        y += 1;
    } else {
        surface.seam(interior, y, style.border);
        y += 1;
    }

    // Action chips, or the honest in-flight state.
    if modal.sending {
        surface.text(
            interior.x,
            y,
            interior.w,
            &sending_label(interior.w, glyph),
            style.muted,
        );
        return;
    }
    let chips = chip_runs(modal, interior.w, glyph);
    // Keycap chips: the `[y]`-style tokens wear the rank-8 static emphasis
    // (safe default = filled primary, allow = secondary container, ask =
    // tertiary container, Esc = tertiary text); the semantic action word
    // stays in the island's base ink (spec §6.5). While the press spring is
    // high the pressed keycap takes its precomputed Press state layer — a
    // truthful local key echo, not a daemon indicator.
    let runs: Vec<(&str, CellStyle)> = chips
        .iter()
        .map(|(text, is_key, role)| {
            (
                *text,
                if *is_key {
                    if Some(*role) == presentation.pressed_key {
                        present_pressed(style.keycap(*role), presentation)
                    } else {
                        style.keycap(*role)
                    }
                } else {
                    style.chip_text
                },
            )
        })
        .collect();
    surface.runs(interior.x, y, interior.w, &runs);
}

/// Apply the precomputed Press state-layer fill to a pressed keycap: the ink
/// stays (its pair was validated on the unwashed fill, and a 10% wash cannot
/// invert the contrast direction), the fill steps one layer. A palette whose
/// layer collapsed keeps the unwashed fill — the corner squish still tells
/// the press.
fn present_pressed(style: CellStyle, presentation: &GatePresentation) -> CellStyle {
    match presentation.pressed_fill {
        Some(fill) => CellStyle { bg: fill, ..style },
        None => style,
    }
}

/// Rank 8 (8b): paint the truthful resolution ghost. The island keeps the
/// element rung, the frame, and the geometry of the gate that just closed,
/// but it carries NO chips, NO `[y]`, and NO `QUESTION` — so the PTY
/// `modal_open` probe cannot trip and the ghost is visibly non-interactive
/// (the daemon is no longer waiting; it captures no keys). The outcome word
/// and the retained description line paint INSTANTLY at full contrast; only
/// the 1-cell rail ink eases from the pending voice to the outcome tone.
/// The whole thing holds ~120ms after settling, then drops.
pub(crate) fn paint_gate_exit(
    surface: &mut Surface<'_>,
    exit: &GateExit,
    theme: &Theme,
    capability: &crate::capability::CapabilityProfile,
    voice: Option<&crate::color_anim::ColorLut>,
) {
    let cols = surface.width();
    let rows = surface.height();
    let glyph = surface.glyph();
    let chrome = island_styles(theme, IslandRung::Element);
    let outcome = exit.outcome.tone(theme);
    let base = chrome.base;
    let muted = chrome.muted;
    // The rail eases through the pending voice -> outcome tone LUT when one
    // survived validation; otherwise it paints the static outcome ink (the
    // never-refuse-a-palette fallback).
    let rail_ink = match voice {
        Some(lut) => capability.color(lut.sample(exit.voice_blend)),
        None => capability.color(outcome),
    };
    let rail_style = CellStyle {
        bold: true,
        fg: rail_ink,
        bg: chrome.fill,
        ..CellStyle::default()
    };
    // The ghost reuses the LIVE gate's captured layout counts (description +
    // body rows) through the same geometry helper, so the island rect and top
    // row never jump between the last interactive frame and the exit.
    let Some(geometry) = gate_geometry(cols, rows, exit.description_rows, exit.body_rows.max(1))
    else {
        // Tiny terminals: a single static outcome band above the dock, keys
        // never advertised because there are none.
        if let Some(row) = crate::state::fallback_row(rows) {
            surface.fill(
                Rect::new(0, row, cols, 1),
                CellStyle {
                    bg: chrome.fill,
                    ..CellStyle::default()
                },
            );
            let word = exit.word();
            let mark = exit.outcome.glyph(glyph);
            let text = clip_cells(&format!(" {mark} {word}"), cols, glyph);
            surface.text(0, row, cols, &text, rail_style);
        }
        return;
    };
    let panel = geometry.panel;
    surface.fill(panel, base);
    island_frame(surface, panel, chrome.border, true);
    let interior = panel.inset(1, 1);
    let mut y = interior.y;
    // Title row: outcome glyph + word, instantly at full contrast in the
    // outcome tone (never success color for a refused/timed-out/cancelled
    // outcome — the tone table owns that).
    surface.fill(Rect::new(interior.x, y, interior.w, 1), base);
    let rail = structural_glyph(glyph, '┃', '|').to_string();
    surface.text(interior.x, y, 1, &rail, rail_style);
    let mark = exit.outcome.glyph(glyph);
    let word = exit.word();
    let title_style = CellStyle {
        bold: true,
        fg: capability.color(outcome),
        bg: chrome.fill,
        ..CellStyle::default()
    };
    surface.text(interior.x + 1, y, 1, mark, title_style);
    let title_width = interior.w.saturating_sub(3);
    surface.text(interior.x + 3, y, title_width, word, title_style);
    y += 1;
    // One muted detail line: the outcome is settled, there is nothing to do.
    let seam = structural_glyph(glyph, '·', '-');
    let detail = format!("resolved {seam} outcome from the daemon record");
    surface.text(
        interior.x,
        y,
        interior.w,
        &clip_cells(&detail, interior.w, glyph),
        muted,
    );
    y += 1;
    // The gate's first description line, retained at full contrast.
    if let Some(line) = exit.description.lines().next() {
        let cells = wrap_rows(line, interior.w, base, true);
        if let Some(first) = cells.first() {
            paint_cells(surface, interior.x, y, interior.w, first);
        }
    }
}

/// One preview row, painted in the tone's voice (spec §6.4/§6.5). Added and
/// removed rows wash the full row width with the load-validated diff roles
/// and carry their sign in the paired ink; the `FILE` headline keeps the
/// path and its `+A -D` stats adjacent, with each stat in its diff ink.
fn paint_preview_row(
    surface: &mut Surface<'_>,
    interior: Rect,
    y: usize,
    line: &PreviewLine,
    style: &Styles,
) {
    match line.tone {
        Tone::Add | Tone::Remove | Tone::AddContinued | Tone::RemoveContinued => {
            let (wash, sign_style, sign) = match line.tone {
                Tone::Add => (style.add_wash, style.add_ink, Some('+')),
                Tone::Remove => (style.remove_wash, style.remove_ink, Some('-')),
                Tone::AddContinued => (style.add_wash, style.add_ink, None),
                _ => (style.remove_wash, style.remove_ink, None),
            };
            surface.fill(Rect::new(interior.x, y, interior.w, 1), wash);
            // Only the first visual row carries the source line's sign.
            // Continuations keep the wash without treating content as a sign.
            if let Some(rest) = sign.and_then(|sign| line.text.strip_prefix(sign)) {
                let head = &line.text[..line.text.len() - rest.len()];
                surface.runs(
                    interior.x,
                    y,
                    interior.w,
                    &[(head, sign_style), (rest, wash)],
                );
            } else {
                surface.text(interior.x, y, interior.w, &line.text, wash);
            }
        }
        Tone::File => {
            if let Some((adds, removes)) = line.stats {
                let suffix = format!("  +{adds} -{removes}");
                if line.text.len() > suffix.len() && line.text.ends_with(&suffix) {
                    let head = &line.text[..line.text.len() - suffix.len()];
                    let plus = format!("+{adds}");
                    let minus = format!("-{removes}");
                    let runs = [
                        (head, style.file),
                        ("  ", style.muted),
                        (plus.as_str(), style.add_stat),
                        (" ", style.base),
                        (minus.as_str(), style.remove_stat),
                    ];
                    surface.runs(interior.x, y, interior.w, &runs);
                    return;
                }
            }
            surface.text(interior.x, y, interior.w, &line.text, style.file);
        }
        Tone::Hunk => {
            surface.text(interior.x, y, interior.w, &line.text, style.hunk);
        }
        Tone::Meta | Tone::Context => {
            surface.text(interior.x, y, interior.w, &line.text, style.muted);
        }
        // The literal command paints in primary (spec §6.5), wrapped by the
        // parse pass, never clipped.
        Tone::Plain => {
            surface.text(interior.x, y, interior.w, &line.text, style.command);
        }
    }
}

/// The immutable paint context of one ask row (bundled to keep the paint
/// function's argument list small; every field is a & reference or a copy).
struct AskRowPaint<'a> {
    style: &'a Styles,
    glyph: GlyphTier,
    presentation: &'a GatePresentation,
}

fn paint_ask_row(
    surface: &mut Surface<'_>,
    modal: &GateModal,
    row: &AskVisualRow,
    interior: Rect,
    y: usize,
    paint: &AskRowPaint<'_>,
) {
    let AskRowPaint {
        style,
        glyph,
        presentation,
    } = *paint;
    let free_row = modal.gate.options.len();
    let focused = row.owner == modal.cursor;
    // Rank 8 (8a.4): the focused row's fill eases through the rank-5/6
    // effects crossfade over `SurfaceId::Gate`; the focus rail glyph and the
    // bold weight land at t=0 and only the FILL moves. Deterministic mode
    // snaps the blend to the exact selection endpoint, so the painted bytes
    // equal the static selection voice.
    let row_style = if focused {
        match presentation.ask_focus {
            Some(focus) => CellStyle {
                fg: focus.fg.unwrap_or(style.selected.fg),
                bg: focus.bg,
                bold: style.selected.bold,
                ..CellStyle::default()
            },
            None => style.selected,
        }
    } else {
        style.base
    };
    // Rank 8 (8a.2): while the press spring is high the FOCUSED row's fill
    // insets one cell per side — a discrete cell change the eye can see.
    // FILL-ONLY: the inset releases pure-background edge cells and never
    // erases the rail glyph or a label character (content sacred).
    surface.fill(Rect::new(interior.x, y, interior.w, 1), row_style);
    if row.owner == free_row && modal.editing {
        // Keep the end of a long draft visible while typing, and state the
        // cap with a live counter instead of stopping silently (§6.6).
        let counter = format!("{}/{}", modal.text_len(), MAX_ANSWER_CHARS);
        let counter_width = counter.chars().count();
        let text_width = interior.w.saturating_sub(counter_width + 1).max(1);
        let chars: Vec<char> = row.text.chars().collect();
        let tail: String = if chars.len() > text_width {
            chars[chars.len() - text_width..].iter().collect()
        } else {
            row.text.clone()
        };
        surface.text(interior.x, y, text_width, &tail, row_style);
        if counter_width < interior.w {
            let x = interior.right() - counter_width;
            surface.text(x, y, counter_width, &counter, style.muted);
        }
        release_inset(surface, interior, y, style, presentation, focused);
        return;
    }
    let mut text = row.text.clone();
    if focused && text.starts_with("  ") {
        // The rail marks the focused row alongside the fill and weight, so
        // the focus fact never rides on color alone.
        let rail = structural_glyph(glyph, '▸', '>').to_string();
        text.replace_range(0..1, &rail);
    }
    // A row wider than the island is clipped with an ellipsis; the wrap
    // pass above has already given every label the full measure, so this
    // only guards the prefix rows at extreme narrowness.
    let label = clip_cells(&text, interior.w, glyph);
    // Rank 8 (8a.3): the option NUMBER wears the tertiary container as the
    // ask's accent. The focused row keeps the one secondary_container
    // selection voice, so tertiary is an accent, never a second selection.
    if row.keycap_len.1 > 0 {
        let cells: Vec<char> = label.chars().collect();
        let start = row.keycap_len.0.min(cells.len());
        let end = (row.keycap_len.0 + row.keycap_len.1).min(cells.len());
        if start < end {
            let prefix: String = cells[..start].iter().collect();
            let digits: String = cells[start..end].iter().collect();
            let suffix: String = cells[end..].iter().collect();
            surface.text(interior.x, y, start, &prefix, row_style);
            surface.text(interior.x + start, y, end - start, &digits, style.ask_key);
            surface.text(
                interior.x + end,
                y,
                interior.w.saturating_sub(end),
                &suffix,
                row_style,
            );
            release_inset(surface, interior, y, style, presentation, focused);
            return;
        }
    }
    surface.text(interior.x, y, interior.w, &label, row_style);
    release_inset(surface, interior, y, style, presentation, focused);
}

/// Rank 8 (8a.2): release the two edge cells of the FOCUSED row while the
/// press pulse is high — FILL-ONLY. Applied AFTER the text, but it blanks an
/// edge cell only when that cell carries no content: the ▸ rail glyph, any
/// label character, and the trailing cell of a wide grapheme all survive.
/// CONTENT SACRED: the inset is chrome, never an eraser.
fn release_inset(
    surface: &mut Surface<'_>,
    interior: Rect,
    y: usize,
    style: &Styles,
    presentation: &GatePresentation,
    focused: bool,
) {
    if !(presentation.pressed && focused && interior.w > 2) {
        return;
    }
    let Some(row) = surface.row_mut(y) else {
        return;
    };
    for x in [interior.x, interior.right() - 1] {
        let Some(cell) = row.get_mut(x) else {
            continue;
        };
        let carries_content = match &cell.content {
            CellContent::Grapheme(grapheme) => !grapheme.trim().is_empty(),
            // The trailing cell of a wide grapheme is part of that content.
            CellContent::Continuation => true,
        };
        if !carries_content {
            *cell = CellState::blank(style.base);
        }
    }
}

fn sending_label(width: usize, glyph: GlyphTier) -> String {
    let seam = structural_glyph(glyph, '·', '-');
    let full = format!("Decision sent {seam} waiting for daemon acknowledgement");
    if full.width() <= width {
        full
    } else {
        clip_cells(&format!("Decision sent {seam} awaiting ack"), width, glyph)
    }
}

/// Small terminals cannot host the island: one opaque band above the dock
/// keeps the gate, its target, the keys, and the hidden-preview fact
/// discoverable. Keys come first so they survive the clip.
fn paint_gate_fallback(surface: &mut Surface<'_>, modal: &GateModal, theme: &Theme) {
    let Some(row) = crate::state::fallback_row(surface.height()) else {
        return;
    };
    let glyph = surface.glyph();
    let style = CellStyle {
        fg: theme.on_surface,
        bg: theme.surface_container_highest,
        ..CellStyle::default()
    };
    surface.fill(Rect::new(0, row, surface.width(), 1), style);
    let width = surface.width();
    if modal.sending {
        surface.text(0, row, width, &sending_label(width, glyph), style);
        return;
    }
    let seam = structural_glyph(glyph, '·', '-');
    let description = modal.gate.description.lines().next().unwrap_or_default();
    let hidden_preview = modal
        .gate
        .preview
        .as_deref()
        .filter(|preview| !preview.trim().is_empty() && modal.gate.kind == GateKind::Approval)
        .map(|preview| {
            let total = preview.lines().count();
            format!(
                " {seam} preview {total} line{} hidden",
                if total == 1 { "" } else { "s" }
            )
        })
        .unwrap_or_default();
    let text = match modal.gate.kind {
        // Keys first, then the hidden-preview fact: on a narrow band both
        // must survive the clip before the description yields.
        GateKind::Approval => {
            format!(" APPROVAL y allow {seam} n deny{hidden_preview} {seam} {description}")
        }
        GateKind::Ask if modal.editing => {
            let escape = editor_escape_label(modal);
            format!(" QUESTION Enter send {seam} Esc{escape} {seam} {description}")
        }
        GateKind::Ask => format!(
            " QUESTION 1-{} choose {seam} Esc dismiss {seam} {description}",
            modal.gate.options.len().clamp(1, 9)
        ),
    };
    let text = clip_cells(&text, surface.width(), glyph);
    surface.text(0, row, surface.width(), &text, style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::{CellContent, CellState};

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn gate(
        kind: GateKind,
        preview: Option<&str>,
        options: &[&str],
        multiple: bool,
    ) -> PendingGate {
        PendingGate {
            gate_id: "7".into(),
            session_id: "s".into(),
            kind,
            description: "edit notes.txt".into(),
            call_id: None,
            fingerprint: None,
            preview: preview.map(str::to_owned),
            options: options.iter().map(|option| (*option).to_owned()).collect(),
            multiple,
        }
    }

    const DIFF: &str =
        "--- a/notes.txt\n+++ b/notes.txt\n@@ -1,2 +1,2 @@\n context\n-old line\n+new line\n\\ No newline at end of file";

    fn paint(cols: usize, rows: usize, modal: &GateModal, glyph: GlyphTier) -> Vec<Vec<CellState>> {
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, glyph);
            paint_gate(&mut surface, modal, &theme());
        }
        buffer
    }

    fn paint_presented(
        cols: usize,
        rows: usize,
        modal: &GateModal,
        glyph: GlyphTier,
        presentation: &GatePresentation,
    ) -> Vec<Vec<CellState>> {
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, glyph);
            paint_gate_presented(&mut surface, modal, &theme(), presentation);
        }
        buffer
    }

    fn paint_exit(cols: usize, rows: usize, exit: &GateExit) -> Vec<Vec<CellState>> {
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::UnicodeSafe);
            paint_gate_exit(
                &mut surface,
                exit,
                &theme(),
                &crate::capability::CapabilityProfile::detect(
                    false,
                    Some("xterm-256color"),
                    Some("truecolor"),
                    true,
                    cols as u16,
                    rows as u16,
                    true,
                ),
                None,
            );
        }
        buffer
    }

    fn has_glyph(buffer: &[Vec<CellState>], glyph: &str) -> bool {
        buffer.iter().any(|row| {
            row.iter()
                .any(|cell| matches!(&cell.content, CellContent::Grapheme(g) if g == glyph))
        })
    }

    /// The island's top-left corner row index, or `None` when it does not
    /// paint. Rounded (`╭`) and square (`┌`) are distinguishable, so this
    /// finds the frame in either press state.
    fn island_top(buffer: &[Vec<CellState>]) -> Option<usize> {
        buffer.iter().position(|row| {
            row.iter().any(|cell| match &cell.content {
                CellContent::Grapheme(g) => g == "╭" || g == "┌",
                CellContent::Continuation => false,
            })
        })
    }

    /// Whether the island frame is rounded (L3) rather than square.
    fn island_rounded(buffer: &[Vec<CellState>]) -> bool {
        has_glyph(buffer, "╭") && has_glyph(buffer, "╯")
    }

    fn text(buffer: &[Vec<CellState>]) -> String {
        let cols = buffer.first().map_or(0, Vec::len);
        crate::picker::surface_text(buffer, Rect::new(0, 0, cols, buffer.len())).join("\n")
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn diff_detection_and_tones_keep_signs_and_source_spans() {
        assert!(looks_like_unified_diff(DIFF));
        assert!(!looks_like_unified_diff("rm -rf build/\n--- not a diff"));
        let lines = preview_lines(DIFF, GlyphTier::UnicodeSafe);
        assert_eq!(lines[0].text, "FILE notes.txt  +1 -1");
        assert_eq!(lines[0].tone, Tone::File);
        assert_eq!(lines[0].stats, Some((1, 1)));
        assert_eq!((lines[0].first_line, lines[0].last_line), (1, 2));
        assert_eq!(lines[1].tone, Tone::Hunk);
        assert_eq!(lines[3].text, "-old line");
        assert_eq!(lines[3].tone, Tone::Remove);
        assert_eq!(lines[4].text, "+new line");
        assert_eq!(lines[4].tone, Tone::Add);
        assert_eq!(lines[5].tone, Tone::Meta);
        assert_eq!(lines[5].last_line, 7);
    }

    #[test]
    fn preview_rows_always_fit_the_interior_width_at_cell_boundaries() {
        let long = "x".repeat(500);
        let view = preview_view(&format!("-{long}\n+{long}"), 36, GlyphTier::UnicodeSafe);
        assert!(view.rows.iter().all(|row| row.text.chars().count() <= 36));
        // A cluster wider than the row becomes a visible replacement cell,
        // never an overflowing or silently vanished grapheme.
        let view = preview_view("界", 1, GlyphTier::UnicodeSafe);
        assert_eq!(view.rows.len(), 1);
        assert!(view.rows[0].text.contains('\u{fffd}'), "{:?}", view.rows);
    }

    #[test]
    fn approval_island_has_title_description_diff_and_semantic_chips() {
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let painted = text(&paint(100, 30, &modal, GlyphTier::UnicodeSafe));
        for expected in [
            "APPROVAL",
            "decision required",
            "edit notes.txt",
            "FILE notes.txt  +1 -1",
            "@@ -1,2 +1,2 @@",
            "-old line",
            "+new line",
            "No newline at end of file",
            // Spec §6.5: `always` is not advertised while no daemon
            // capability carries policy persistence.
            "[y] allow",
            "deny (default)",
            "[Esc] deny",
        ] {
            assert!(
                painted.contains(expected),
                "missing {expected:?}: {painted}"
            );
        }
        assert!(!painted.contains("always"), "{painted}");
        // L3 vocabulary: the gate frame is rounded in the Unicode tier.
        assert!(painted.contains('╭'));
        assert!(painted.contains('╯'));
    }

    #[test]
    fn add_and_remove_lines_are_tinted_and_signed() {
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let buffer = paint(100, 30, &modal, GlyphTier::UnicodeSafe);
        let theme = theme();
        let find = |needle: &str| {
            buffer
                .iter()
                .find_map(|row| {
                    let line: String = row
                        .iter()
                        .map(|cell| match &cell.content {
                            crate::surface::CellContent::Grapheme(g) => g.as_str(),
                            _ => "",
                        })
                        .collect();
                    let x = line.find(needle)?;
                    Some(row[line[..x].chars().count()].style)
                })
                .unwrap()
        };
        // The sign rides the paired diff ink on the load-validated wash.
        let add = find("+new line");
        assert_eq!(add.fg, theme.diff_added_ink);
        assert_eq!(add.bg, theme.diff_added_wash);
        let remove = find("-old line");
        assert_eq!(remove.fg, theme.diff_removed_ink);
        assert_eq!(remove.bg, theme.diff_removed_wash);
        // The whole row washes, not just the text cells: every cell of the
        // island interior on the add row carries the added wash, gaps
        // included (the frame border and the field outside stay put).
        let geometry = gate_layout(&modal, 100, 30, GlyphTier::UnicodeSafe).expect("island fits");
        let interior = geometry.panel.inset(1, 1);
        let add_row = buffer
            .iter()
            .find(|row| {
                let line: String = row
                    .iter()
                    .filter_map(|cell| match &cell.content {
                        crate::surface::CellContent::Grapheme(g) => Some(g.as_str()),
                        _ => None,
                    })
                    .collect();
                line.contains("+new line")
            })
            .expect("add row painted");
        assert!(
            add_row[interior.x..interior.right()]
                .iter()
                .all(|cell| cell.style.bg == theme.diff_added_wash),
            "add row does not wash across the interior"
        );
        // The island itself stays on the element fill.
        assert_eq!(find("APPROVAL").bg, theme.surface_container_highest);
    }

    #[test]
    fn hunk_header_rides_the_diff_hunk_ink_and_file_stats_keep_their_tint() {
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let buffer = paint(100, 30, &modal, GlyphTier::UnicodeSafe);
        let theme = theme();
        let hunk = buffer
            .iter()
            .find(|row| {
                let line: String = row
                    .iter()
                    .filter_map(|cell| match &cell.content {
                        crate::surface::CellContent::Grapheme(g) => Some(g.as_str()),
                        _ => None,
                    })
                    .collect();
                line.contains("@@ -1,2 +1,2 @@")
            })
            .expect("hunk header painted");
        let hunk_cell = hunk
            .iter()
            .find(|cell| {
                matches!(
                    &cell.content,
                    crate::surface::CellContent::Grapheme(g) if g == "@"
                )
            })
            .expect("hunk text");
        assert_eq!(hunk_cell.style.fg, theme.diff_hunk);
        // The FILE headline keeps path and stats adjacent, with each stat in
        // its diff ink on the island fill.
        let file = buffer
            .iter()
            .find(|row| {
                let line: String = row
                    .iter()
                    .filter_map(|cell| match &cell.content {
                        crate::surface::CellContent::Grapheme(g) => Some(g.as_str()),
                        _ => None,
                    })
                    .collect();
                line.contains("FILE notes.txt  +1 -1")
            })
            .expect("file header painted");
        let plus = file
            .iter()
            .find(|cell| {
                matches!(
                    &cell.content,
                    crate::surface::CellContent::Grapheme(g) if g == "+"
                )
            })
            .expect("+1 stat cell");
        assert_eq!(plus.style.fg, theme.diff_added_ink);
        let minus = file
            .iter()
            .find(|cell| {
                matches!(
                    &cell.content,
                    crate::surface::CellContent::Grapheme(g) if g == "-"
                )
            })
            .expect("-1 stat cell");
        assert_eq!(minus.style.fg, theme.diff_removed_ink);
    }

    #[test]
    fn long_preview_states_the_hidden_remainder_and_scrolls() {
        let long: String = std::iter::once("@@ -1,60 +1,60 @@".to_owned())
            .chain((0..60).map(|index| format!("+line {index}")))
            .collect::<Vec<_>>()
            .join("\n");
        let mut modal = GateModal::new(gate(GateKind::Approval, Some(&long), &[], false));
        let painted = text(&paint(80, 24, &modal, GlyphTier::UnicodeSafe));
        assert!(painted.contains("of 61"), "{painted}");
        assert!(painted.contains("hidden"), "{painted}");
        assert!(painted.contains("Up/Down"), "{painted}");
        assert!(painted.contains("+line 0"));
        assert_eq!(handle_key(&mut modal, key(KeyCode::End)), GateKey::Changed);
        let scrolled = text(&paint(80, 24, &modal, GlyphTier::UnicodeSafe));
        assert!(scrolled.contains("+line 59"), "{scrolled}");
        assert!(!scrolled.contains("+line 0\n"));
    }

    #[test]
    fn narrow_preview_reports_true_totals_and_keeps_allow_controls() {
        let preview: String = (0..340)
            .map(|index| format!("apply patch {index} to shard {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut modal = GateModal::new(gate(GateKind::Approval, Some(&preview), &[], false));
        let painted = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        // True total and shown span, with an explicit hidden fact.
        assert!(painted.contains("340"), "total missing: {painted}");
        assert!(painted.contains("1-6/340"), "shown span missing: {painted}");
        assert!(painted.contains("hidden"), "hidden fact missing: {painted}");
        // The allow/deny controls stay live next to the truncation fact;
        // `always` is never advertised (spec §6.5).
        assert!(painted.contains("[y] allow"), "{painted}");
        assert!(!painted.contains("always"), "{painted}");
        // Nothing paints wider than the island.
        for line in painted.lines() {
            assert!(line.trim_end().chars().count() <= 40, "{line:?}");
        }
        // End reaches the true last line (scroll is clamped to the wrapped
        // row count, not the parsed line count).
        assert_eq!(handle_key(&mut modal, key(KeyCode::End)), GateKey::Changed);
        let scrolled = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        assert!(scrolled.contains("patch 339"), "{scrolled}");
        assert!(scrolled.contains("334-340/340"), "{scrolled}");
    }

    #[test]
    fn huge_diff_names_the_true_line_total_and_says_content_is_hidden() {
        let mut preview = String::from("--- a/big.txt\n+++ b/big.txt\n@@ -1,5000 +1,5000 @@\n");
        for index in 0..5000 {
            preview.push_str(&format!("+line {index}\n"));
        }
        let modal = GateModal::new(gate(GateKind::Approval, Some(&preview), &[], false));
        let painted = text(&paint(80, 24, &modal, GlyphTier::UnicodeSafe));
        // True total (5003 source lines), the shown span, and the cap that
        // hid the rest, stated on the seam (spec §6.5).
        assert!(painted.contains("5003"), "total missing: {painted}");
        assert!(
            painted.contains("1-10 of 5003"),
            "shown span missing: {painted}"
        );
        assert!(painted.contains("(cap 400)"), "cap fact missing: {painted}");
        // The FILE headline counts the whole payload, not just the cap.
        assert!(painted.contains("FILE big.txt  +5000 -0"), "{painted}");
        assert!(painted.contains("+line 0"), "{painted}");
        // Allow/deny controls remain live under the truncation fact.
        assert!(painted.contains("[y] allow"), "{painted}");
        assert!(painted.contains("deny (default)"), "{painted}");
    }

    #[test]
    fn huge_command_wraps_instead_of_clipping_and_reports_hidden_rows() {
        let command = format!("kern deploy --stage prod {} TAILMARK-3390", "x".repeat(400));
        let mut modal = GateModal::new(gate(GateKind::Approval, Some(&command), &[], false));
        let painted = text(&paint(60, 16, &modal, GlyphTier::Ascii));
        assert!(painted.contains("kern deploy --stage prod"), "{painted}");
        // The tail is wrapped onto a later row, not clipped away.
        assert!(!painted.contains("TAILMARK-3390"), "unexpectedly visible");
        assert!(painted.contains("hidden"), "hidden fact missing: {painted}");
        assert!(painted.contains("rows 1-3/10"), "{painted}");
        assert_eq!(handle_key(&mut modal, key(KeyCode::End)), GateKey::Changed);
        let scrolled = text(&paint(60, 16, &modal, GlyphTier::Ascii));
        // The tail survives the wrap (it may straddle a row boundary).
        assert!(
            scrolled.contains("TAILMA") && scrolled.contains("RK-3390"),
            "wrap lost the tail: {scrolled}"
        );
        assert!(scrolled.contains("8-10/10"), "{scrolled}");
    }

    #[test]
    fn approval_keys_are_semantic_and_enter_never_allows() {
        let mut modal = GateModal::new(gate(GateKind::Approval, None, &[], false));
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Char('y'))),
            GateKey::Send(GateAction::Allow)
        );
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Char('a'))),
            GateKey::Send(GateAction::AllowFamily)
        );
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Char('n'))),
            GateKey::Send(GateAction::Deny)
        );
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Esc)),
            GateKey::Send(GateAction::Deny)
        );
        assert!(matches!(
            handle_key(&mut modal, key(KeyCode::Enter)),
            GateKey::Notice(_)
        ));
        let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert_eq!(handle_key(&mut modal, ctrl_y), GateKey::Ignored);
    }

    #[test]
    fn single_choice_ask_picks_by_digit_or_enter() {
        let mut modal = GateModal::new(gate(GateKind::Ask, None, &["keep", "replace"], false));
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Char('2'))),
            GateKey::Send(GateAction::Answer {
                index: 1,
                text: "replace".into()
            })
        );
        assert!(matches!(
            handle_key(&mut modal, key(KeyCode::Char('9'))),
            GateKey::Notice(_)
        ));
        handle_key(&mut modal, key(KeyCode::Down));
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Enter)),
            GateKey::Send(GateAction::Answer {
                index: 1,
                text: "replace".into()
            })
        );
        let painted = text(&paint(100, 30, &modal, GlyphTier::UnicodeSafe));
        assert!(
            painted.contains("QUESTION") && painted.contains("choose one"),
            "{painted}"
        );
        assert!(painted.contains("▸ 2. replace"), "{painted}");
        assert!(!painted.contains("[x]") && !painted.contains("[ ]"));
    }

    #[test]
    fn multiple_choice_ask_checks_with_space_and_sends_the_checked_set() {
        let mut modal = GateModal::new(gate(GateKind::Ask, None, &["a", "b", "c"], true));
        handle_key(&mut modal, key(KeyCode::Char(' ')));
        handle_key(&mut modal, key(KeyCode::Char('3')));
        let painted = text(&paint(100, 30, &modal, GlyphTier::Ascii));
        assert!(painted.contains("[x] 1. a"), "{painted}");
        assert!(painted.contains("[ ] 2. b"), "{painted}");
        assert!(painted.contains("> [x] 3. c"), "{painted}");
        assert!(painted.contains("[Space] check"), "{painted}");
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Enter)),
            GateKey::Send(GateAction::Choose {
                indices: vec![0, 2],
                labels: vec!["a".into(), "c".into()]
            })
        );
        // Nothing checked: Enter sends the focused option, like Python.
        let mut fresh = GateModal::new(gate(GateKind::Ask, None, &["a", "b"], true));
        handle_key(&mut fresh, key(KeyCode::Down));
        assert_eq!(
            handle_key(&mut fresh, key(KeyCode::Enter)),
            GateKey::Send(GateAction::Choose {
                indices: vec![1],
                labels: vec!["b".into()]
            })
        );
    }

    #[test]
    fn free_text_editor_types_any_letter_and_esc_returns_to_options_first() {
        let mut modal = GateModal::new(gate(GateKind::Ask, None, &["keep"], false));
        handle_key(&mut modal, key(KeyCode::End));
        handle_key(&mut modal, key(KeyCode::Enter));
        assert!(modal.is_editing());
        assert!(matches!(
            handle_key(&mut modal, key(KeyCode::Enter)),
            GateKey::Notice(_)
        ));
        for c in "yes, quit".chars() {
            handle_key(&mut modal, key(KeyCode::Char(c)));
        }
        let painted = text(&paint(100, 30, &modal, GlyphTier::UnicodeSafe));
        assert!(painted.contains("✎ yes, quit"), "{painted}");
        assert!(painted.contains("[Enter] send"), "{painted}");
        assert_eq!(handle_key(&mut modal, key(KeyCode::Esc)), GateKey::Changed);
        assert!(!modal.is_editing());
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Esc)),
            GateKey::Send(GateAction::Dismiss)
        );
        handle_key(&mut modal, key(KeyCode::Enter));
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Enter)),
            GateKey::Send(GateAction::Text("yes, quit".into()))
        );
    }

    #[test]
    fn optionless_ask_opens_in_the_editor_and_esc_dismisses() {
        let mut modal = GateModal::new(gate(GateKind::Ask, None, &[], false));
        assert!(modal.is_editing());
        modal.insert_text("line one\nline two");
        assert_eq!(modal.text, "line one line two");
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Esc)),
            GateKey::Send(GateAction::Dismiss)
        );
        let painted = text(&paint(100, 30, &modal, GlyphTier::UnicodeSafe));
        assert!(painted.contains("free-text answer"), "{painted}");
    }

    #[test]
    fn sync_keeps_cursor_state_for_the_same_gate_only() {
        let first = gate(GateKind::Ask, None, &["a", "b"], true);
        let mut slot = None;
        sync(&mut slot, Some(&first));
        slot.as_mut().unwrap().checked[1] = true;
        sync(&mut slot, Some(&first));
        assert!(slot.as_ref().unwrap().checked[1]);
        let mut other = first.clone();
        other.gate_id = "8".into();
        sync(&mut slot, Some(&other));
        assert!(!slot.as_ref().unwrap().checked[1]);
        sync(&mut slot, None);
        assert!(slot.is_none());
    }

    #[test]
    fn ascii_tier_and_narrow_width_degrade_without_unicode_or_overflow() {
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let painted = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        assert!(painted.contains("[y] allow"), "{painted}");
        assert!(painted.contains("+new line"));
        for glyph in ['┌', '─', '▸', '✎', '…'] {
            assert!(
                !painted.contains(glyph),
                "unicode {glyph} in ascii: {painted}"
            );
        }
        assert!(!painted.contains('\u{fffd}'));
    }

    #[test]
    fn island_stays_above_the_notice_band_and_dock() {
        for (cols, rows) in [(120, 34), (80, 24), (60, 20), (44, 16)] {
            let geometry = gate_geometry(cols, rows, 3, 40).expect("island fits");
            // The long preview uses all field rows without covering feedback.
            assert_eq!(geometry.panel.y, 0, "{cols}x{rows}: {geometry:?}");
            assert!(
                geometry.panel.bottom() <= crate::state::field_end_for_height(rows),
                "{cols}x{rows}: {geometry:?}"
            );
            assert!(geometry.panel.right() <= cols);
            assert!(geometry.body_rows >= 1);
        }
    }

    #[test]
    fn small_terminal_uses_a_single_band_with_the_keys() {
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let painted = text(&paint(30, 10, &modal, GlyphTier::Ascii));
        assert!(painted.contains("APPROVAL y allow - n deny"), "{painted}");
        // Keys and the hidden-preview fact outrank the description, so both
        // survive the band clip.
        let wide_band = text(&paint(56, 8, &modal, GlyphTier::Ascii));
        assert!(wide_band.contains("preview 7 lines hidden"), "{wide_band}");
    }

    #[test]
    fn scroll_keys_address_the_description_as_well_as_the_preview() {
        let long: String = std::iter::once("@@ -1,60 +1,60 @@".to_owned())
            .chain((0..60).map(|index| format!("+line {index}")))
            .collect::<Vec<_>>()
            .join("\n");
        let mut pending = gate(GateKind::Approval, Some(&long), &[], false);
        pending.description = "approve the deploy".into();
        let mut modal = GateModal::new(pending);
        let painted = text(&paint(80, 24, &modal, GlyphTier::UnicodeSafe));
        assert!(painted.contains("approve the deploy"), "{painted}");
        // End scrolls past the description into the preview tail.
        assert_eq!(handle_key(&mut modal, key(KeyCode::End)), GateKey::Changed);
        let scrolled = text(&paint(80, 24, &modal, GlyphTier::UnicodeSafe));
        assert!(!scrolled.contains("approve the deploy"), "{scrolled}");
        assert!(scrolled.contains("+line 59"), "{scrolled}");
        // Home returns to the description: one window addresses both.
        assert_eq!(handle_key(&mut modal, key(KeyCode::Home)), GateKey::Changed);
        let home = text(&paint(80, 24, &modal, GlyphTier::UnicodeSafe));
        assert!(home.contains("approve the deploy"), "{home}");
    }

    #[test]
    fn gate_names_the_session_short_id_and_action_family() {
        let mut approval = gate(GateKind::Approval, None, &[], false);
        approval.session_id = "01890a5d-ac96-774b-bcce-b302099a8057".into();
        let modal = GateModal::new(approval);
        let painted = text(&paint(100, 30, &modal, GlyphTier::UnicodeSafe));
        // The family is the daemon's own rule granularity (the head of its
        // description); the session id is shortened by the shared helper.
        assert!(painted.contains("family edit notes.txt"), "{painted}");
        assert!(painted.contains("session 01890a5d"), "{painted}");
        let ask = GateModal::new(gate(GateKind::Ask, None, &["keep"], false));
        let painted = text(&paint(100, 30, &ask, GlyphTier::UnicodeSafe));
        assert!(painted.contains("session s"), "{painted}");
    }

    #[test]
    fn command_preview_paints_in_primary_ink() {
        let modal = GateModal::new(gate(
            GateKind::Approval,
            Some("kern deploy --stage prod"),
            &[],
            false,
        ));
        let buffer = paint(100, 30, &modal, GlyphTier::UnicodeSafe);
        let theme = theme();
        let row = buffer
            .iter()
            .find(|row| {
                let line: String = row
                    .iter()
                    .filter_map(|cell| match &cell.content {
                        crate::surface::CellContent::Grapheme(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                line.contains("kern deploy")
            })
            .expect("command row painted");
        let x = row
            .iter()
            .position(|cell| {
                matches!(&cell.content,
                crate::surface::CellContent::Grapheme(text) if text == "k")
            })
            .expect("command start");
        assert_eq!(
            row[x].style.fg, theme.primary,
            "command ink must be primary"
        );
    }

    #[test]
    fn ask_labels_wrap_and_count_their_remainder_instead_of_clipping() {
        let label = "word ".repeat(60);
        let mut modal = GateModal::new(gate(GateKind::Ask, None, &[&label], false));
        let painted = text(&paint(40, 30, &modal, GlyphTier::Ascii));
        // The label wraps across rows; the rows held back by the per-option
        // budget are counted, never dropped.
        assert!(painted.contains("+4 more"), "{painted}");
        assert!(painted.contains("word"), "{painted}");
        for line in painted.lines() {
            assert!(line.chars().count() <= 40, "{line:?}");
        }
        // The focused option's continuation rows carry the selected-row
        // fill (rank 5: the shared island vocabulary swaps to the secondary
        // container pair).
        modal.cursor = 0;
        let buffer = paint(40, 30, &modal, GlyphTier::Ascii);
        let theme = theme();
        let filled = buffer
            .iter()
            .filter(|row| {
                row.iter()
                    .filter(|cell| cell.style.bg == theme.secondary_container)
                    .count()
                    > 4
            })
            .count();
        assert!(filled > 1, "continuation rows lost the selection fill");
    }

    #[test]
    fn free_text_editor_states_the_cap_instead_of_stopping_silently() {
        let mut modal = GateModal::new(gate(GateKind::Ask, None, &[], false));
        let payload = "w".repeat(MAX_ANSWER_CHARS + 40);
        modal.insert_text(&payload);
        assert_eq!(modal.text_len(), MAX_ANSWER_CHARS, "cap is enforced");
        let painted = text(&paint(100, 30, &modal, GlyphTier::Ascii));
        assert!(painted.contains("2000/2000"), "{painted}");
    }

    #[test]
    fn gate_frame_is_rounded_in_unicode_and_plus_cornered_in_ascii() {
        let modal = GateModal::new(gate(GateKind::Approval, None, &[], false));
        let unicode = text(&paint(60, 20, &modal, GlyphTier::UnicodeSafe));
        for corner in ['╭', '╮', '╰', '╯'] {
            assert!(unicode.contains(corner), "missing {corner}: {unicode}");
        }
        assert!(!unicode.contains('┌'));
        let ascii = text(&paint(60, 20, &modal, GlyphTier::Ascii));
        assert!(ascii.matches('+').count() >= 4, "{ascii}");
        for glyph in ['╭', '┌', '┃'] {
            assert!(!ascii.contains(glyph), "{glyph} in ascii: {ascii}");
        }
    }

    #[test]
    fn gate_clears_every_cell_of_its_island_rect_at_every_width_and_tier() {
        // Regression pin: transcript ink must never bleed through the gate
        // island (the `eAPPROVAL` leak at 60 columns). The gate is painted
        // over a buffer pre-filled with a marker glyph; no marker may
        // survive inside the island rect — corners and edges included — at
        // any width, in either glyph tier.
        let marker = CellState {
            content: crate::surface::CellContent::Grapheme("M".into()),
            style: CellStyle {
                fg: crossterm::style::Color::Rgb {
                    r: 255,
                    g: 0,
                    b: 255,
                },
                ..CellStyle::default()
            },
        };
        for (cols, rows) in [(80usize, 24usize), (60, 20), (40, 16)] {
            for glyph in [GlyphTier::UnicodeSafe, GlyphTier::Ascii] {
                let modal = GateModal::new(gate(
                    GateKind::Approval,
                    Some("kern deploy --stage prod with a long tail of flags"),
                    &[],
                    false,
                ));
                let mut buffer = vec![vec![marker.clone(); cols]; rows];
                {
                    let mut surface = Surface::new(&mut buffer, cols, glyph);
                    paint_gate(&mut surface, &modal, &theme());
                }
                let geometry = gate_layout(&modal, cols, rows, glyph).expect("island fits");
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
                        assert!(
                            !matches!(
                                &cell.content,
                                crate::surface::CellContent::Grapheme(g) if g == "M"
                            ),
                            "{cols}x{rows} {glyph:?}: marker survived at ({x},{y})"
                        );
                    }
                }
                // The island also stays inside the field viewport, so the
                // composer-docked notice band and the status lane keep their cells.

                assert!(
                    geometry.panel.bottom() <= crate::state::field_end_for_height(rows),
                    "{cols}x{rows}: {geometry:?}"
                );
            }
        }
    }

    #[test]
    fn gate_preview_and_transcript_card_render_the_same_hunk() {
        // Both surfaces parse through the one shared parser and render the
        // same hunk structure: identical header text and signed lines, and
        // the same paired washes under the change rows.
        let theme = theme();
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let painted = text(&paint(80, 24, &modal, GlyphTier::UnicodeSafe));
        let card = crate::diff_view::diff_rows(
            &parse_unified_diff(DIFF),
            crate::diff_view::DiffOptions {
                width: 40,
                glyph: GlyphTier::UnicodeSafe,
                surface: theme.surface_container_high,
                file_headers: true,
                bodies: true,
                max_rows: None,
            },
            &theme,
        );
        let card_text: String = card
            .iter()
            .map(|row| {
                row.spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in ["@@ -1,2 +1,2 @@", "-old line", "+new line"] {
            assert!(
                painted.contains(expected) && card_text.contains(expected),
                "gate and card disagree on {expected:?}\ngate: {painted}\ncard: {card_text}"
            );
        }
        let card_add = card
            .iter()
            .find(|row| row.spans.iter().any(|span| span.text == "+"))
            .expect("card add row");
        assert_eq!(card_add.bg, Some(theme.diff_added_wash), "card add wash");
        // The gate's add row washes with the very same role.
        let buffer = paint(80, 24, &modal, GlyphTier::UnicodeSafe);
        let gate_add = buffer
            .iter()
            .find(|row| {
                let line: String = row
                    .iter()
                    .filter_map(|cell| match &cell.content {
                        crate::surface::CellContent::Grapheme(g) => Some(g.as_str()),
                        _ => None,
                    })
                    .collect();
                line.contains("+new line")
            })
            .expect("gate add row");
        assert_eq!(
            gate_add[3].style.bg, theme.diff_added_wash,
            "gate add wash matches the card wash"
        );
    }

    #[test]
    fn forty_column_gate_preserves_acknowledgement_and_decision_keys() {
        let mut modal =
            GateModal::new(gate(GateKind::Approval, Some(&"x".repeat(400)), &[], false));
        let initial = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        assert!(initial.contains("[y] allow"), "{initial}");
        assert!(initial.contains("[n/Esc] deny"), "{initial}");
        assert!(initial.contains("hidden"), "{initial}");
        modal.sending = true;
        for rows in [10, 20] {
            let sending = text(&paint(40, rows, &modal, GlyphTier::Ascii));
            assert!(sending.contains("Decision sent"), "{sending}");
            assert!(sending.contains("awaiting ack"), "{sending}");
            assert!(!sending.contains("allow"), "stale controls: {sending}");
            assert!(!sending.contains("deny"), "stale controls: {sending}");
        }
    }

    #[test]
    fn ascii_modal_uses_ascii_structural_separators_in_every_state() {
        let mut modal =
            GateModal::new(gate(GateKind::Approval, Some(&"x".repeat(400)), &[], false));
        for sending in [false, true] {
            modal.sending = sending;
            let painted = text(&paint(40, 20, &modal, GlyphTier::Ascii));
            assert!(painted.is_ascii(), "non-ASCII structural glyph: {painted}");
        }
        let ask = GateModal::new(gate(GateKind::Ask, None, &["first", "second"], true));
        let painted = text(&paint(40, 20, &ask, GlyphTier::Ascii));
        assert!(painted.is_ascii(), "non-ASCII ask hint: {painted}");
    }

    #[test]
    fn optionless_question_advertises_dismiss_not_back() {
        let mut modal = GateModal::new(gate(GateKind::Ask, None, &[], false));
        let painted = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        assert!(painted.contains("[Esc] dismiss"), "{painted}");
        assert!(!painted.contains("Esc] back"), "{painted}");
        let fallback = text(&paint(40, 10, &modal, GlyphTier::Ascii));
        assert!(fallback.contains("Esc dismiss"), "{fallback}");
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Esc)),
            GateKey::Send(GateAction::Dismiss)
        );
    }

    #[test]
    fn long_diff_continuations_keep_utf8_and_scroll_to_the_tail() {
        let preview = format!(
            "--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-old\n+{}TAIL",
            "界".repeat(120)
        );
        let mut modal = GateModal::new(gate(GateKind::Approval, Some(&preview), &[], false));
        let first = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        assert!(first.contains("+界"), "{first}");
        assert!(first.contains("hidden"), "{first}");
        assert!(!first.contains("TAIL"), "{first}");
        assert_eq!(handle_key(&mut modal, key(KeyCode::End)), GateKey::Changed);
        let last = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        assert!(last.contains("TAIL"), "{last}");
        assert!(last.contains("[n/Esc] deny"), "{last}");
    }

    #[test]
    fn ascii_timeout_has_no_decision_keys_in_island_or_fallback() {
        use crate::tool_grouping::Outcome;

        for rows in [10, 20] {
            let cols = 40;
            let mut pending = Some(GateModal::new(gate(GateKind::Approval, None, &[], false)));
            let exit = GateExit::capture(
                pending.as_ref().unwrap(),
                cols,
                rows,
                GlyphTier::Ascii,
                Outcome::Timeout,
            )
            .expect("confirmed timeout");
            sync(&mut pending, None);
            assert!(pending.is_none());
            let mut buffer = vec![vec![CellState::default(); cols]; rows];
            let capability = crate::capability::CapabilityProfile::detect(
                false,
                Some("dumb"),
                None,
                false,
                cols as u16,
                rows as u16,
                true,
            );
            paint_gate_exit(
                &mut Surface::new(&mut buffer, cols, GlyphTier::Ascii),
                &exit,
                &theme(),
                &capability,
                None,
            );
            let painted = text(&buffer);
            assert!(painted.is_ascii(), "{painted}");
            assert!(painted.contains("TIMED OUT"), "{painted}");
            assert!(!painted.contains("[y]"), "{painted}");
            assert!(!painted.contains("[n/Esc]"), "{painted}");
            assert!(!painted.contains("ALLOWED"), "{painted}");
        }
    }

    #[test]
    fn forty_column_multiple_choice_keeps_all_action_hints() {
        let modal = GateModal::new(gate(GateKind::Ask, None, &["first", "second"], true));
        let painted = text(&paint(40, 20, &modal, GlyphTier::Ascii));
        for hint in ["[Space] mark", "[Enter] OK", "[Esc] skip"] {
            assert!(painted.contains(hint), "missing {hint}: {painted}");
        }
    }

    #[test]
    fn gate_chips_use_the_static_button_emphasis_roles() {
        // Rank 8 (8a.3) DELIBERATE static role change: the SAFE DEFAULT
        // (`[n]` deny) takes the filled primary moment, `[y] allow` the
        // secondary-container tonal wash, and `[Esc] deny` tertiary text —
        // no longer one chip wash for every key. The wording contract is
        // unchanged (spec §6.5).
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let buffer = paint(100, 30, &modal, GlyphTier::UnicodeSafe);
        let theme = theme();
        let chips = crate::color_anim::GateChipRoles::from_theme(&theme);
        let find_key = |needle: &str| {
            buffer
                .iter()
                .find_map(|row| {
                    let line: String = row
                        .iter()
                        .filter_map(|cell| match &cell.content {
                            crate::surface::CellContent::Grapheme(g) => Some(g.as_str()),
                            _ => None,
                        })
                        .collect();
                    let x = line.find(needle)?;
                    Some(row[line[..x].chars().count()].style)
                })
                .unwrap_or_else(|| panic!("keycap {needle} painted"))
        };
        // `[y] allow` is the tonal secondary container, not a filled primary.
        let allow = find_key("[y]");
        assert_eq!(allow.bg, chips.allow_key.fill, "allow keycap fill");
        assert_eq!(allow.fg, chips.allow_key.ink, "allow keycap ink");
        assert!(allow.bold, "allow keycap weight");
        // `[n] deny (default)` is the ONE filled primary moment.
        let deny = find_key("[n]");
        assert_eq!(deny.bg, chips.default_key.fill, "default keycap fill");
        assert_eq!(deny.fg, chips.default_key.ink, "default keycap ink");
        assert_ne!(deny.bg, allow.bg, "deny and allow must not share a wash");
        // `[Esc] deny` is tertiary text: no fill, tertiary ink.
        let esc = find_key("[Esc]");
        assert_eq!(
            esc.bg, theme.surface_container_highest,
            "esc keeps the fill"
        );
        assert_eq!(esc.fg, chips.tertiary_text, "esc tertiary ink");
        // The wording contract is unchanged, full and short forms.
        let painted = text(&buffer);
        assert!(painted.contains("[y] allow"), "{painted}");
        assert!(painted.contains("deny (default)"), "{painted}");
        assert!(painted.contains("[Esc] deny"), "{painted}");
        assert!(!painted.contains("always"), "{painted}");
    }

    #[test]
    fn slide_offset_translates_the_island_and_clamps_inside_the_field() {
        // Rank 8 (8a.1): the entry slide offsets the ISLAND RECT only —
        // position, never content. offset 0 is the settled frame; a larger
        // offset sits strictly lower; the offset is clamped so the island
        // bottom never crosses the status lane + dock (rows - 4).
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        for (cols, rows) in [(100usize, 30usize), (80, 24), (60, 20), (40, 16)] {
            let settled = paint_presented(
                cols,
                rows,
                &modal,
                GlyphTier::UnicodeSafe,
                &GatePresentation::default(),
            );
            let top = island_top(&settled).expect("island paints");
            // Deterministic slide: offset 0 is the final position, so the
            // static paint and the presented paint agree byte for byte.
            assert_eq!(
                settled,
                paint(cols, rows, &modal, GlyphTier::UnicodeSafe),
                "{cols}x{rows}: the default presentation must be the legacy paint"
            );
            // A 2-row offset moves the island down by exactly the slack that
            // fits (or not at all when the island already touches the lane).
            let offset = GatePresentation {
                offset_rows: 2,
                ..GatePresentation::default()
            };
            let sliding = paint_presented(cols, rows, &modal, GlyphTier::UnicodeSafe, &offset);
            let slid_top = island_top(&sliding).expect("sliding island paints");
            let geometry =
                gate_layout(&modal, cols, rows, GlyphTier::UnicodeSafe).expect("geometry");
            let bottom_limit = crate::state::field_end_for_height(rows);
            let slack = bottom_limit.saturating_sub(geometry.panel.bottom());
            assert_eq!(
                slid_top,
                top + slack.min(2),
                "{cols}x{rows}: slide must clamp to the field slack"
            );
            // The island bottom never crosses the status lane at any offset.
            let maximum = GatePresentation {
                offset_rows: usize::MAX,
                ..GatePresentation::default()
            };
            let clamped = paint_presented(cols, rows, &modal, GlyphTier::UnicodeSafe, &maximum);
            let clamped_top = island_top(&clamped).expect("clamped island paints");
            assert!(
                clamped_top + geometry.panel.h <= bottom_limit,
                "{cols}x{rows}: island bottom crossed the status lane"
            );
            // Content is sacred: the title/description chips still paint in
            // full contrast at the slid position (no fade, no blanking).
            let painted = text(&clamped);
            assert!(painted.contains("APPROVAL"), "{cols}x{rows}: {painted}");
            assert!(
                painted.contains("edit notes.txt"),
                "{cols}x{rows}: {painted}"
            );
            assert!(painted.contains("[y] allow"), "{cols}x{rows}: {painted}");
        }
    }

    #[test]
    fn press_squishes_corners_only_while_pressed() {
        // Rank 8 (8a.2): cell-native press. The live gate is rounded; the
        // pressed gate is SQUARE; releasing restores the rounded L3 frame.
        // This is a discrete cell change, visible at cell granularity.
        let modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        let idle = paint(100, 30, &modal, GlyphTier::UnicodeSafe);
        assert!(island_rounded(&idle), "idle must be rounded");
        let pressed = GatePresentation {
            pressed: true,
            pressed_key: Some(PressKind::Default),
            pressed_fill: Some(theme().primary),
            ..GatePresentation::default()
        };
        let buffer = paint_presented(100, 30, &modal, GlyphTier::UnicodeSafe, &pressed);
        assert!(
            !island_rounded(&buffer),
            "pressed gate must squish its corners square"
        );
        // The content is byte-identical: only the four corner cells changed.
        let pressed_text = text(&buffer);
        let idle_text = text(&idle);
        for fact in ["APPROVAL", "edit notes.txt", "[y] allow", "deny (default)"] {
            assert!(pressed_text.contains(fact), "pressed lost {fact}");
            assert!(idle_text.contains(fact), "idle lost {fact}");
        }
        // In the ASCII tier the corners are already `+`, so the squish is a
        // designed no-op: the keycap Press layer + ask inset carry the tell.
        let ascii_idle = paint(100, 30, &modal, GlyphTier::Ascii);
        let ascii_pressed = paint_presented(
            100,
            30,
            &modal,
            GlyphTier::Ascii,
            &GatePresentation {
                pressed: true,
                ..GatePresentation::default()
            },
        );
        assert_eq!(
            text(&ascii_idle),
            text(&ascii_pressed),
            "ASCII press tell must not corrupt any text cell"
        );
    }

    #[test]
    fn press_kind_only_fires_for_decision_keys() {
        // Rank 8 (8a.2): navigation and free-text typing NEVER animate;
        // only a key that actually dispatches a decision presses.
        let mut modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        for code in [
            KeyCode::Char('y'),
            KeyCode::Char('a'),
            KeyCode::Char('n'),
            KeyCode::Esc,
        ] {
            let event = key(code);
            let outcome = handle_key(&mut modal, event);
            assert!(
                matches!(outcome, GateKey::Send(_)),
                "{code:?} must dispatch"
            );
            assert!(
                press_kind_for(event, &outcome).is_some(),
                "{code:?} must press its keycap"
            );
        }
        // Navigation changes state but must not press.
        for code in [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Home,
            KeyCode::End,
        ] {
            let event = key(code);
            let outcome = handle_key(&mut modal, event);
            assert!(
                press_kind_for(event, &outcome).is_none(),
                "{code:?} must never animate"
            );
        }
        // Enter never allows: it stores a notice, so it never presses.
        let event = key(KeyCode::Enter);
        let outcome = handle_key(&mut modal, event);
        assert!(matches!(outcome, GateKey::Notice(_)));
        assert!(
            press_kind_for(event, &outcome).is_none(),
            "a notice must not claim a dispatch press"
        );
        // A key-up never presses (the release retargets the pulse to 0).
        let release = KeyEvent::new_with_kind(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert!(press_kind_for(release, &GateKey::Send(crate::input::GateAction::Allow)).is_none());
        // Ask: digits, Space, Enter dispatch (Space only on a choice row).
        let mut ask = GateModal::new(gate(GateKind::Ask, None, &["staging", "production"], false));
        for code in [KeyCode::Char('1'), KeyCode::Enter, KeyCode::Esc] {
            let event = key(code);
            let outcome = handle_key(&mut ask, event);
            assert!(
                press_kind_for(event, &outcome).is_some(),
                "ask {code:?} must press"
            );
        }
        // Ask navigation must stay quiet.
        let event = key(KeyCode::Down);
        let outcome = handle_key(&mut ask, event);
        assert!(press_kind_for(event, &outcome).is_none());
    }

    #[test]
    fn ask_focus_inset_releases_the_edge_cells_only_while_pressed() {
        // Rank 8 (8a.2): the focused ask row's fill insets one cell per side
        // while pressed; the text/rail/weight are unchanged. The unfocused
        // rows never inset.
        let modal = GateModal::new(gate(GateKind::Ask, None, &["staging", "production"], false));
        let geometry = gate_layout(&modal, 80, 24, GlyphTier::UnicodeSafe).expect("geometry");
        let interior = geometry.panel.inset(1, 1);
        let idle = paint(80, 24, &modal, GlyphTier::UnicodeSafe);
        let pressed = paint_presented(
            80,
            24,
            &modal,
            GlyphTier::UnicodeSafe,
            &GatePresentation {
                pressed: true,
                ..GatePresentation::default()
            },
        );
        // Find the focused-row band: the row whose leading cell carries the
        // selection background (secondary_container) at rest. The number
        // keycap steps out of that wash on purpose (tertiary accent), so the
        // discriminator is the first cell, not the whole row.
        let theme = theme();
        let focus_y = idle
            .iter()
            .position(|row| row[interior.x].style.bg == theme.secondary_container)
            .expect("focused ask row painted");
        assert_eq!(
            idle[focus_y][interior.x].style.bg, theme.secondary_container,
            "idle focus row owns the selection voice"
        );
        // CONTENT SACRED: the first cell is the ▸ rail glyph — the fill-only
        // inset preserves it (and its selection voice), never erases it.
        assert!(
            matches!(&pressed[focus_y][interior.x].content, CellContent::Grapheme(g) if g == "▸"),
            "pressed focus row must keep its ▸ rail glyph"
        );
        assert_eq!(
            pressed[focus_y][interior.x].style.bg, theme.secondary_container,
            "the rail cell keeps the selection voice"
        );
        assert_eq!(
            pressed[focus_y][interior.right() - 1].style.bg,
            theme.surface_container_highest,
            "pressed focus row releases its last (background) cell"
        );
        // One cell in from each edge the fill remains: the inset is exactly
        // one cell, not a collapse.
        assert_eq!(
            pressed[focus_y][interior.x + 1].style.bg,
            theme.secondary_container,
            "the inset must be exactly one cell"
        );
        // Text is unchanged.
        assert_eq!(
            text(&idle).matches("staging").count(),
            text(&pressed).matches("staging").count()
        );
    }

    #[test]
    fn pressed_inset_preserves_the_rail_glyph_and_a_full_width_label() {
        // Rank 8 (8a.2) CONTENT SACRED: the press inset is FILL-ONLY. It may
        // release a pure-background edge cell, but it must never erase the
        // focused row's ▸ rail glyph (first cell) nor the last character of a
        // label that wraps to the full interior width (last cell).
        let theme = theme();
        // (1) Short label: the first cell is the rail glyph and must survive.
        let modal = GateModal::new(gate(GateKind::Ask, None, &["staging", "production"], false));
        let geometry = gate_layout(&modal, 80, 24, GlyphTier::UnicodeSafe).expect("geometry");
        let interior = geometry.panel.inset(1, 1);
        let pressed = paint_presented(
            80,
            24,
            &modal,
            GlyphTier::UnicodeSafe,
            &GatePresentation {
                pressed: true,
                ..GatePresentation::default()
            },
        );
        let focus_y = pressed
            .iter()
            .position(
                |row| matches!(&row[interior.x].content, CellContent::Grapheme(g) if g == "▸"),
            )
            .expect("focused ask row carries the ▸ rail");
        assert!(
            matches!(&pressed[focus_y][interior.x].content, CellContent::Grapheme(g) if g == "▸"),
            "the press inset erased the focus rail glyph"
        );
        assert_eq!(
            pressed[focus_y][interior.x].style.bg, theme.secondary_container,
            "the rail cell keeps the selection voice (it is content, not chrome)"
        );
        // (2) Full-width label: the last interior cell is a label character and
        // must survive the inset too.
        let label_width = interior.w.saturating_sub(5); // head "  1. " is 5 cells
        let label = "x".repeat(label_width);
        let wide = GateModal::new(gate(GateKind::Ask, None, &[label.as_str()], false));
        let wide_geometry = gate_layout(&wide, 80, 24, GlyphTier::UnicodeSafe).expect("geometry");
        let wide_interior = wide_geometry.panel.inset(1, 1);
        let wide_idle = paint(80, 24, &wide, GlyphTier::UnicodeSafe);
        let wide_pressed = paint_presented(
            80,
            24,
            &wide,
            GlyphTier::UnicodeSafe,
            &GatePresentation {
                pressed: true,
                ..GatePresentation::default()
            },
        );
        let wide_focus_y = wide_idle
            .iter()
            .position(|row| row[wide_interior.x].style.bg == theme.secondary_container)
            .expect("focused wide row painted");
        // Sanity: the label really fills the row to its last cell at rest.
        assert!(
            matches!(&wide_idle[wide_focus_y][wide_interior.right() - 1].content, CellContent::Grapheme(g) if g == "x"),
            "the test label must reach the last interior cell"
        );
        assert!(
            matches!(&wide_pressed[wide_focus_y][wide_interior.right() - 1].content, CellContent::Grapheme(g) if g == "x"),
            "the press inset erased the last character of a full-width label"
        );
        assert!(
            matches!(&wide_pressed[wide_focus_y][wide_interior.x].content, CellContent::Grapheme(g) if g == "▸"),
            "the press inset erased the rail on the full-width row"
        );
    }

    #[test]
    fn ask_number_keycap_wears_the_tertiary_container() {
        // Rank 8 (8a.3): the option NUMBER is the ask's tertiary accent; the
        // focused row KEEPS the one secondary_container selection voice, so
        // tertiary is an accent, never a second selection voice.
        let modal = GateModal::new(gate(GateKind::Ask, None, &["staging", "production"], false));
        let buffer = paint(80, 24, &modal, GlyphTier::UnicodeSafe);
        let theme = theme();
        let chips = crate::color_anim::GateChipRoles::from_theme(&theme);
        // Row for option 2 (unfocused): the digit "2" wears the tertiary pair
        // on the island fill.
        let (x, y) = buffer
            .iter()
            .enumerate()
            .find_map(|(y, row)| {
                let line: String = row
                    .iter()
                    .filter_map(|cell| match &cell.content {
                        crate::surface::CellContent::Grapheme(g) => Some(g.as_str()),
                        _ => None,
                    })
                    .collect();
                let x = line.find("production")?;
                // The digit sits two cells before the label head.
                Some((line[..x].chars().count() - "2. ".len(), y))
            })
            .expect("second option painted");
        let digit = buffer[y][x].style;
        assert_eq!(digit.fg, chips.ask_key.ink, "number keycap ink");
        assert_eq!(digit.bg, chips.ask_key.fill, "number keycap fill");
        assert!(digit.bold, "number keycap weight");
        // The description label beside it keeps the island base ink.
        let label_cell = buffer[y][x + "2. ".len()].style;
        assert_eq!(label_cell.fg, theme.on_surface, "label keeps the base ink");
        assert_eq!(label_cell.bg, theme.surface_container_highest);
        // The ask rail is the tertiary voice (replacing the legacy accent).
        let rail = buffer
            .iter()
            .find_map(|row| {
                row.iter().find(|cell| {
                    matches!(
                        &cell.content,
                        crate::surface::CellContent::Grapheme(g) if g == "┃"
                    )
                })
            })
            .expect("rail painted");
        assert_eq!(rail.style.fg, chips.tertiary_text, "ask rail is tertiary");
    }

    #[test]
    fn ghost_maps_every_confirmed_outcome_and_refuses_uncertain() {
        // Rank 8 (8b): the ghost paints ONLY a confirmed outcome. Running,
        // Uncertain, and Failed never ghost — motion never lies.
        use crate::tool_grouping::{classify_status, Outcome};
        // (record status, approval word, ask word)
        let cases: &[(&str, &str, &str)] = &[
            ("allow", "ALLOWED", "ANSWERED"),
            ("approved", "ALLOWED", "ANSWERED"),
            ("answered", "ALLOWED", "ANSWERED"),
            ("deny", "DENIED", "DISMISSED"),
            ("refused", "DENIED", "DISMISSED"),
            ("cancelled", "DENIED", "DISMISSED"),
            ("timeout", "TIMED OUT", "TIMED OUT"),
        ];
        for (status, approval_word, ask_word) in cases {
            for (kind, expect_word) in [
                (GateKind::Approval, *approval_word),
                (GateKind::Ask, *ask_word),
            ] {
                let outcome = classify_status(Some(status));
                let exit = GateExit::new(kind.clone(), "edit notes.txt".into(), outcome, 0, 1)
                    .unwrap_or_else(|| panic!("{status} must ghost for {kind:?}"));
                assert_eq!(exit.word(), expect_word, "{kind:?} {status}");
                assert!(
                    !exit.outcome.glyph(GlyphTier::UnicodeSafe).is_empty(),
                    "{status} must carry a glyph"
                );
                // Refused/stopped/timeout outcomes are NEVER success.
                if matches!(
                    exit.outcome,
                    Outcome::Refused | Outcome::Stopped | Outcome::Timeout
                ) {
                    assert_ne!(
                        exit.outcome,
                        Outcome::Ok,
                        "{status} must never read as success"
                    );
                    assert_eq!(
                        exit.outcome.tone(&theme()),
                        theme().warning,
                        "{status} must paint the warning voice"
                    );
                }
                // The ghost NEVER paints chips, `[y]`, or `QUESTION` — the
                // PTY `modal_open` probe must not trip, and the ghost is
                // visibly non-interactive.
                let mut buffer = vec![vec![CellState::default(); 100]; 30];
                {
                    let mut surface = Surface::new(&mut buffer, 100, GlyphTier::UnicodeSafe);
                    paint_gate_exit(
                        &mut surface,
                        &exit,
                        &theme(),
                        &crate::capability::CapabilityProfile::detect(
                            false,
                            Some("xterm-256color"),
                            Some("truecolor"),
                            true,
                            100,
                            30,
                            true,
                        ),
                        None,
                    );
                }
                let painted = text(&buffer);
                assert!(
                    !painted.contains("[y]") && !painted.contains("QUESTION"),
                    "the ghost tripped the modal_open probe: {painted}"
                );
                assert!(
                    !painted.contains("[n]"),
                    "the ghost painted a chip: {painted}"
                );
                assert!(
                    painted.contains(expect_word),
                    "ghost missing {expect_word}: {painted}"
                );
                assert!(
                    painted.contains("edit notes.txt"),
                    "ghost dropped the description: {painted}"
                );
            }
        }
        // Uncertain / Running / Failed never ghost. `dismissed` is the gate's own
        // local-ack status word for an ask dismissal, and `classify_status`
        // does not recognize it — so it reads Uncertain and correctly drops
        // instantly rather than claiming a settled outcome.
        for status in [
            None,
            Some("dismissed"),
            Some("waiting for operator · y allow / n deny"),
            Some("unknown"),
            Some("failed"),
            Some("running"),
        ] {
            assert!(
                GateExit::new(
                    GateKind::Approval,
                    "edit notes.txt".into(),
                    classify_status(status),
                    0,
                    1,
                )
                .is_none(),
                "{status:?} must NOT ghost"
            );
        }
    }

    #[test]
    fn blocked_quit_and_enter_never_allow_report_on_the_notice_band() {
        let mut modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        // `q` cannot close a gate the daemon is waiting on; the feedback
        // lands on the notice band, which the island must not cover.
        assert!(matches!(
            handle_key(&mut modal, key(KeyCode::Char('q'))),
            GateKey::Notice(_)
        ));
        assert_eq!(
            modal.notice,
            Some("pending gate is still open; resolve it before detaching")
        );
        // Enter never allows: it explains the rule instead of sending.
        modal.notice = None;
        assert!(matches!(
            handle_key(&mut modal, key(KeyCode::Enter)),
            GateKey::Notice(_)
        ));
        assert!(modal
            .notice
            .is_some_and(|notice| notice.contains("Enter never allows")));
        // The gate is still open and no action was sent by either key.
        assert!(modal.notice.is_some());
        // The island never paints the composer-docked notice row: geometry stays above it.
        let geometry = gate_layout(&modal, 60, 20, GlyphTier::UnicodeSafe).expect("island fits");
        assert!(geometry.panel.bottom() <= crate::state::notice_row_for_height(20));
    }

    #[test]
    fn exit_ghost_keeps_the_live_gate_island_geometry() {
        // Rank 8 (8b) "same rung and geometry": the resolution ghost must reuse
        // the LIVE gate's island rect so the exit never shrinks/jumps between
        // the last interactive frame and the ghost. Approval body = description
        // + preview rows; ask body = option rows — both taller than the ghost's
        // own description-only content, so a description-only geometry jumps.
        use crate::tool_grouping::Outcome;
        for (kind, preview, options) in [
            (GateKind::Approval, Some(DIFF), &[][..]),
            (GateKind::Ask, None, &["staging", "production"][..]),
        ] {
            let modal = GateModal::new(gate(kind.clone(), preview, options, false));
            let live = paint(100, 30, &modal, GlyphTier::UnicodeSafe);
            let exit = GateExit::capture(&modal, 100, 30, GlyphTier::UnicodeSafe, Outcome::Ok)
                .expect("confirmed outcome ghosts");
            let ghost = paint_exit(100, 30, &exit);
            assert_eq!(
                island_top(&live),
                island_top(&ghost),
                "{kind:?}: the ghost island jumped from the live gate's top row"
            );
            let live_geometry = gate_layout(&modal, 100, 30, GlyphTier::UnicodeSafe).expect("live");
            let ghost_geometry =
                gate_geometry(100, 30, exit.description_rows, exit.body_rows.max(1))
                    .expect("ghost");
            assert_eq!(
                live_geometry.panel, ghost_geometry.panel,
                "{kind:?}: the ghost island rect differs from the live gate"
            );
        }
    }

    // ---- w28-tui-chrome-stall: the approval deadline caption ----

    fn approval_modal(timeout_s: Option<u64>) -> GateModal {
        let mut modal = GateModal::new(gate(GateKind::Approval, Some(DIFF), &[], false));
        modal.approval_timeout_s = timeout_s;
        modal.deterministic = false;
        modal
    }

    #[test]
    fn approval_timeout_caption_states_the_reported_policy_exactly() {
        for seconds in [5, 300, 3661, 86_400] {
            let modal = approval_modal(Some(seconds));
            assert_eq!(
                approval_timeout_hint(&modal),
                Some(format!("Timeout policy: {seconds}s"))
            );
        }
    }

    /// No reported policy means no caption: the island never guesses a
    /// duration, and an Ask gate never wears an approval deadline.
    #[test]
    fn approval_timeout_caption_is_absent_without_a_reported_policy() {
        assert_eq!(approval_timeout_hint(&approval_modal(None)), None);
        let mut ask = GateModal::new(gate(GateKind::Ask, None, &["staging"], false));
        ask.approval_timeout_s = Some(300);
        assert_eq!(approval_timeout_hint(&ask), None);
    }

    /// Deterministic capture omits the caption entirely, so a PTY snapshot
    /// stays byte-identical whatever the daemon reports.
    #[test]
    fn deterministic_capture_omits_the_approval_timeout_caption() {
        let mut modal = approval_modal(Some(300));
        modal.deterministic = true;
        assert_eq!(approval_timeout_hint(&modal), None);
        let painted = text(&paint(100, 30, &modal, GlyphTier::UnicodeSafe));
        assert!(!painted.contains("Timeout policy"), "{painted}");
        assert_eq!(
            paint(100, 30, &modal, GlyphTier::UnicodeSafe),
            paint(100, 30, &approval_modal(None), GlyphTier::UnicodeSafe)
        );
        // And the same modal with the flag cleared paints the caption.
        modal.deterministic = false;
        let painted = text(&paint(100, 30, &modal, GlyphTier::UnicodeSafe));
        assert!(painted.contains("Timeout policy: 300s"), "{painted}");
    }

    /// The caption lives on the title row, right-aligned, and never overflows
    /// the island at 40/80/120 columns. Below the fit width the static role
    /// word stands in instead of a clipped caption.
    #[test]
    fn approval_timeout_caption_fits_the_title_row_at_every_width() {
        let modal = approval_modal(Some(300));
        for cols in [40usize, 80, 120] {
            let buffer = paint(cols, 30, &modal, GlyphTier::UnicodeSafe);
            let painted = text(&buffer);
            assert!(painted.contains("APPROVAL"), "{cols}: {painted}");
            assert!(
                painted.contains("Timeout policy: 300s"),
                "{cols}: {painted}"
            );
            // Nothing is painted outside the frame.
            let row_width = buffer[0].len();
            assert!(row_width == cols, "{cols}");
        }
        // A terminal too narrow for the caption shows the static role word (or
        // nothing at all) — never a clipped caption.
        for cols in [20usize, 22, 24] {
            let painted = text(&paint(cols, 30, &modal, GlyphTier::UnicodeSafe));
            assert!(!painted.contains("Timeout policy"), "{cols}: {painted}");
        }
    }

    /// The ASCII tier keeps the caption readable: the words are ASCII, and
    /// the glyph tier never adds a non-ASCII byte to the island.
    #[test]
    fn approval_timeout_caption_is_ascii_safe() {
        let modal = approval_modal(Some(300));
        let painted = text(&paint(80, 30, &modal, GlyphTier::Ascii));
        assert!(painted.contains("Timeout policy: 300s"), "{painted}");
    }

    #[test]
    fn approval_key_a_sends_allow_similar_when_scope_present() {
        let mut modal = GateModal::new(gate(GateKind::Approval, None, &[], false));
        modal.scope_key = Some("ssh:10.42.0.10".into());
        modal.scope_label = Some("ssh -> 10.42.0.10".into());
        assert_eq!(
            handle_key(&mut modal, key(KeyCode::Char('a'))),
            GateKey::Send(GateAction::AllowSimilar)
        );

        let mut key_only = GateModal::new(gate(GateKind::Approval, None, &[], false));
        key_only.scope_key = Some("cargo:test".into());
        assert_eq!(
            handle_key(&mut key_only, key(KeyCode::Char('a'))),
            GateKey::Send(GateAction::AllowSimilar)
        );
    }

    #[test]
    fn a_question_breaks_between_words_and_an_approval_keeps_every_character() {
        let long = "Garder l'ancien format et ajouter seulement un point de reprise facultatif à la fin de chaque tour de conversation";
        let mut question = gate(GateKind::Ask, None, &[long], false);
        question.description = long.into();
        let buffer = paint(80, 30, &GateModal::new(question), GlyphTier::Ascii);
        let rows = crate::picker::surface_text(&buffer, Rect::new(0, 0, 80, 30));
        let read = rows.join(" ").replace('|', " ");
        let shown: Vec<_> = read.split_whitespace().collect();
        for word in long.split(' ') {
            let count = long.split(' ').filter(|other| *other == word).count();
            let seen = shown.iter().filter(|other| **other == word).count();
            assert!(seen >= 2 * count, "{word}: {rows:#?}");
        }

        let command =
            "  git  push   origin main --force-with-lease  --follow-tags && printf '%s   %s' a b ";
        for width in [10, 17, 40, 74] {
            let rows = wrap_rows(command, width, CellStyle::default(), true);
            let text: String = rows
                .iter()
                .flatten()
                .map(|cell| match &cell.content {
                    CellContent::Grapheme(text) => text.as_str(),
                    _ => "",
                })
                .collect();
            assert_eq!(text, command, "at {width}");
        }
        let preview = preview_view(command, 32, GlyphTier::UnicodeSafe);
        let rows: Vec<_> = preview.rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(rows.concat(), command);
        for option in ["--force-with-lease", "--follow-tags"] {
            assert!(rows.iter().any(|row| row.contains(option)), "{rows:?}");
        }
    }
}

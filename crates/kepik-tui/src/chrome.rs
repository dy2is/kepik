//! Status lanes, notices, and composer chrome helpers.
//!
//! These functions only shape daemon-provided view state into styled runs.
//! They never issue RPCs, read files, or invent facts. The renderer owns the
//! physical row; this module owns the hierarchy and truncation priority.

use crate::capability::{GlyphTier, LayoutBand};
use crate::state::ViewState;
use crate::surface::{structural_glyph, CellStyle};
use crate::theme::Theme;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// A styled text run on a chrome row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) text: String,
    pub(crate) style: CellStyle,
}

impl Run {
    fn new(text: impl Into<String>, style: CellStyle) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

/// The tail of the working directory distinguishes checkouts. If a truncated
/// tail has fewer than 12 cells to work with, an overflow chip is clearer.
const CWD_TAIL_MIN: usize = 12;
const CWD_TAIL_MAX: usize = 48;

fn seam(glyph: GlyphTier) -> &'static str {
    if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    }
}

fn muted(theme: &Theme) -> CellStyle {
    // Chrome polish: the fact bar paints text only on the terminal background,
    // with no tonal fill behind the runs.
    CellStyle {
        fg: theme.on_surface_variant,
        ..CellStyle::default()
    }
}

fn plain(theme: &Theme) -> CellStyle {
    CellStyle {
        fg: theme.on_surface,
        ..CellStyle::default()
    }
}

fn tinted(fg: crossterm::style::Color) -> CellStyle {
    CellStyle {
        fg,
        ..CellStyle::default()
    }
}

fn turn_status(
    view: &ViewState,
    theme: &Theme,
    glyph: GlyphTier,
    spinner_phase: usize,
    connected: bool,
    wait: &crate::wait::WaitFacts,
) -> (String, CellStyle) {
    // M3 Expressive rank 7: the TURN lane paints the REAL daemon wait class.
    // A pending approval is a live operator-facing state: it earns voice ink
    // even while the generation state is idle, and stays visually still (no
    // spinner) while awaiting the human. Static facts stay muted with no
    // glyph (spec §6.10: only live states earn voice ink + glyph). While the
    // decision is in flight the lane must agree with the island footer: two
    // painted facts cannot disagree about whether the gate is waiting.
    let class = crate::wait::wait_class(
        view.generation,
        view.gate_modal.as_ref(),
        connected,
        wait.running_tools,
    );
    // Live machine waits animate the discrete braille loop when ambient motion
    // is allowed; otherwise they paint the static glyph byte-identical to the
    // legacy deterministic frame. The Ascii tier never animates (spinner_glyph
    // returns a static '*'), so words carry the state there.
    let live_glyph = || crate::surface::spinner_glyph(glyph, spinner_phase);
    if matches!(
        class,
        crate::wait::WaitClass::Streaming | crate::wait::WaitClass::Thinking
    ) {
        if let Some(retry) = view.provider_retry {
            return (
                format!("  {} {}", live_glyph(), retry.label()),
                tinted(theme.warning),
            );
        }
    }
    match class {
        crate::wait::WaitClass::Gate => {
            let question = view
                .gate_modal
                .as_ref()
                .is_some_and(|modal| modal.gate.kind == kepik_types::GateKind::Ask);
            let words = if question {
                "  answer needed"
            } else {
                "  approval needed"
            };
            (words.to_owned(), tinted(theme.warning))
        }
        crate::wait::WaitClass::GateAck => (
            // M3 Expressive rank 4: pending is a state, not an action.
            format!(
                "  {}decision sent{}awaiting acknowledgement",
                if wait.spinner_live {
                    format!("{} ", live_glyph())
                } else {
                    String::new()
                },
                seam(glyph)
            ),
            tinted(theme.tertiary),
        ),
        crate::wait::WaitClass::Offline => (
            // The link is down: we cannot see the daemon, so we never claim a
            // live generation state. Error voice, frozen glyph (rank 7 fixes
            // the lie where the lane kept spinning "generating" offline).
            format!("  {} link down", structural_glyph(glyph, '⚠', '!')),
            tinted(theme.error),
        ),
        crate::wait::WaitClass::Idle => ("  idle".to_owned(), plain(theme)),
        crate::wait::WaitClass::Suspended => ("  suspended".to_owned(), tinted(theme.warning)),
        crate::wait::WaitClass::Error => (
            format!("  {} error", structural_glyph(glyph, '⚠', '!')),
            tinted(theme.error),
        ),
        crate::wait::WaitClass::Tool => (
            if wait.spinner_live {
                format!("  {} running tool", live_glyph())
            } else {
                format!("  {} running tool", structural_glyph(glyph, '◌', 'o'))
            },
            tinted(theme.primary),
        ),
        crate::wait::WaitClass::Streaming => (
            // The generating word and phase-0 braille glyph are preserved
            // verbatim (PTY pins); the phase advances only when spinner_live.
            format!(
                "  {} generating",
                crate::surface::spinner_glyph(glyph, spinner_phase)
            ),
            tinted(theme.primary),
        ),
        crate::wait::WaitClass::Thinking => (
            if wait.spinner_live {
                format!("  {} waiting for response", live_glyph())
            } else {
                format!(
                    "  {} waiting for response",
                    structural_glyph(glyph, '◌', 'o')
                )
            },
            tinted(theme.primary),
        ),
    }
}

/// Marty UX wave D4: the durable STOP badge's WORD — the tool-grouping
/// classifier glyph plus "STOP" plus the daemon reason verbatim (control bytes
/// stripped, length bounded). The slim lane no longer paints the badge, but the
/// Info tab and the turn toast both read this one builder so the vocabulary and
/// the outcome truth can never drift between them.
pub(crate) fn stop_badge_word(reason: &str, glyph: GlyphTier) -> String {
    let reason: String = reason
        .chars()
        .filter(|character| !character.is_control())
        .take(crate::state::STOP_REASON_MAX)
        .collect();
    let outcome = crate::tool_grouping::classify_status(Some(reason.as_str()));
    format!("{} STOP {reason}", outcome.glyph(glyph))
}

/// Marty UX wave D4: the STOP badge as a contained run — the inverse pair
/// (fill `inverse_surface`, bold glyph+word in the stepped inverse voice).
/// ONE outcome truth: the SAME classifier the tool cards use drives the voice,
/// so an unrecognized reason is Uncertain/warning, never a false red failure.
/// Monochrome survives via glyph+word when the inverse pair collapses.
pub(crate) fn stop_badge_run(reason: &str, theme: &Theme, glyph: GlyphTier) -> Run {
    let outcome = crate::tool_grouping::classify_status(Some(reason));
    Run::new(
        stop_badge_word(reason, glyph),
        CellStyle {
            fg: outcome.inverse_voice(theme),
            bg: theme.inverse_surface,
            bold: true,
            ..CellStyle::default()
        },
    )
}

/// Marty UX wave D4: the facts the slim status lane no longer paints, re-homed
/// into the Info tab as plain label/value rows. The bytes are the SAME facts
/// the old footer pinned — "TURN   idle" keeps its exact spacing, the STOP
/// badge keeps the tool-grouping classifier — so the PTY flows read them off
/// the Info panel instead of the bar. Rows are omitted when their fact is
/// absent; nothing here is invented.
pub(crate) fn info_status_rows(
    view: &ViewState,
    connection_label: &str,
    theme: &Theme,
    glyph: GlyphTier,
    wait: &crate::wait::WaitFacts,
) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    rows.push(("Link".to_owned(), connection_label.to_owned()));
    if view.view_only == Some(true) {
        rows.push((
            "Ownership".to_owned(),
            match view.owner.as_deref() {
                Some(owner) => format!("view-only · {owner}"),
                None => "view-only".to_owned(),
            },
        ));
    }
    // The turn fact rides the SAME builder the old footer lane used, so the
    // pinned bytes survive the move: "TURN " label space + the value's leading
    // pair is exactly the legacy "TURN   idle" fragment.
    let (status, _) = turn_status(view, theme, glyph, 0, connection_label == "connected", wait);
    rows.push(("Turn".to_owned(), format!("TURN {status}")));
    if view.queue_depth > 0 {
        rows.push(("Queue".to_owned(), view.queue_depth.to_string()));
    }
    if view.pending_new_content > 0 {
        rows.push((
            "New content".to_owned(),
            view.pending_new_content.to_string(),
        ));
    }
    if !view.tasks.is_empty() {
        let done = view
            .tasks
            .iter()
            .filter(|task| task.status == "done")
            .count();
        rows.push(("Plan".to_owned(), format!("{done}/{}", view.tasks.len())));
    }
    if let Some(review) = view.review.as_ref() {
        rows.push(("Review".to_owned(), review.verdict.clone()));
    }
    // M3 Expressive rank 7: the honest client-observed wait facts, re-homed
    // from the footer lane. `wait Ns` is the CLIENT wait duration, not daemon
    // processing time; `no updates Ns` is the uncertain stall fact. Both arrive
    // as `None` under deterministic mode, so captures stay byte-stable.
    if let Some(elapsed) = wait.elapsed {
        rows.push(("Wait".to_owned(), format!("wait {}s", elapsed.as_secs())));
    }
    if let Some(stalled) = wait.stalled {
        rows.push((
            "Stall".to_owned(),
            format!("no updates {}s", stalled.as_secs()),
        ));
    }
    if let Some(reason) = view.stop_reason.as_deref() {
        rows.push(("Stop".to_owned(), stop_badge_word(reason, glyph)));
    }
    rows
}

/// Marty UX wave D4: the slim status lane painted on the LAST row, below the
/// composer. It carries three facts and no labels: the turn word (the same
/// `turn_status` builder the old footer used, so glyph+word still carries every
/// wait class for monochrome and screen readers), the three-state context
/// percentage, and the truncated tail of the daemon-reported working directory.
/// No "LINK", "TURN", "USE", or "STOP" label text — those facts live in the
/// Info tab (`info_status_rows`) and the transient turn toast. The context fact
/// is priority 1 so Minimal and Recovery bands keep it; the directory is the
/// first fact dropped when the row is narrow.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slim_status_runs(
    view: &ViewState,
    connection_label: &str,
    theme: &Theme,
    glyph: GlyphTier,
    spinner_phase: usize,
    band: LayoutBand,
    width: usize,
    wait: &crate::wait::WaitFacts,
) -> Vec<Run> {
    // Chrome polish: the row paints text only — no corner marks reserve cells,
    // so the whole width is available to the facts.
    let available = width;
    let separator = seam(glyph);
    let (status, mut status_style) = turn_status(
        view,
        theme,
        glyph,
        spinner_phase,
        connection_label == "connected",
        wait,
    );
    let mut status = status.trim_start();
    let context = match view.ctx_percent_label().as_str() {
        "–" if glyph == GlyphTier::Ascii => "-".to_owned(),
        value => value.to_owned(),
    };
    let context_width = "ctx ".width() + context.width();
    // The words of a wait matter more than its count when the lane is narrow.
    if status.width() + separator.width() + context_width > available {
        status = status.split(" (attempt").next().unwrap_or(status);
    }
    if available < context_width + separator.width() + 1 {
        return vec![Run::new(
            ellipsize_glyph(&format!("ctx {context}"), available, glyph),
            plain(theme),
        )];
    }

    // Optional facts are ordered from most to least important. Only the
    // directory may shrink: its tail identifies the checkout. Sanitize its
    // controls before measuring so paint cannot turn them into extra cells.
    let mut optional: Vec<(Run, bool)> = Vec::new();
    // The calm stall cue (w28-tui-chrome-stall): `wait.rs` owns the
    // client-observed stall clock and already applies the threshold and the
    // deterministic-capture policy. What the client observed is silence —
    // never a failure claim and never a progress percentage. The lane paints
    // the short label; the Info tab keeps the exact duration.
    let stall_cue = "no updates";
    let stalled = view.provider_retry.is_none()
        && wait.stalled.is_some()
        && crate::wait::wait_class(
            view.generation,
            view.gate_modal.as_ref(),
            connection_label == "connected",
            wait.running_tools,
        )
        .is_live_machine_wait();
    if stalled {
        if status.width()
            + separator.width()
            + stall_cue.width()
            + separator.width()
            + context_width
            <= available
        {
            optional.push((Run::new(stall_cue, tinted(theme.warning)), false));
        } else if stall_cue.width() + separator.width() + context_width <= available {
            // Too narrow for both words: the cue replaces the wait word rather
            // than leaving either one truncated.
            status = stall_cue;
            status_style = tinted(theme.warning);
        }
    }
    if view.pending_new_content > 0 {
        optional.push((
            Run::new(
                format!("NEW {}{separator}Ctrl-End latest", view.pending_new_content),
                tinted(theme.primary),
            ),
            false,
        ));
    }
    let cwd_raw = view
        .cwd
        .as_deref()
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    let cwd = strip_windows_verbatim_prefix(&cwd_raw);
    let mut dropped = 0;
    if !cwd.is_empty() {
        if matches!(band, LayoutBand::Minimal | LayoutBand::Recovery) {
            dropped += 1;
        } else {
            optional.push((
                Run::new(
                    ellipsize_tail_glyph(&cwd, CWD_TAIL_MAX, glyph),
                    muted(theme),
                ),
                true,
            ));
        }
    }

    // Account for the overflow chip during fitting, not afterwards; otherwise
    // a perfectly full row can silently omit the fact that something was lost.
    let chip = |count| {
        if count == 0 {
            String::new()
        } else {
            format!(" {}+{count}", structural_glyph(glyph, '…', '.'))
        }
    };
    loop {
        let used = status.width()
            + separator.width()
            + context_width
            + optional
                .iter()
                .map(|(run, _)| separator.width() + run.text.width())
                .sum::<usize>()
            + chip(dropped).width();
        if used <= available {
            break;
        }
        let Some((last, tail)) = optional.last_mut() else {
            break;
        };
        let room = available.saturating_sub(used - last.text.width());
        if *tail && room >= CWD_TAIL_MIN {
            last.text = ellipsize_tail_glyph(&last.text, room, glyph);
            break;
        }
        optional.pop();
        dropped += 1;
    }
    let mut overflow = chip(dropped);
    // On pathological sub-recovery widths, context wins over even the chip.
    if separator.width() + context_width + overflow.width() + 1 > available {
        overflow.clear();
    }
    let rest = separator.width()
        + context_width
        + overflow.width()
        + optional
            .iter()
            .map(|(run, _)| separator.width() + run.text.width())
            .sum::<usize>();
    let mut runs = vec![
        Run::new(
            ellipsize_glyph(status, available.saturating_sub(rest), glyph),
            status_style,
        ),
        Run::new(separator, muted(theme)),
        Run::new("ctx ", muted(theme)),
        Run::new(context, plain(theme)),
    ];
    for (run, _) in optional {
        runs.push(Run::new(separator, muted(theme)));
        runs.push(run);
    }
    if !overflow.is_empty() {
        runs.push(Run::new(overflow, muted(theme)));
    }
    runs
}

fn ellipsize_glyph(text: &str, width: usize, glyph: GlyphTier) -> String {
    ellipsize_with_marker(text, width, structural_glyph(glyph, '…', '~'))
}

/// Strip Windows extended-length verbatim path prefixes for clean TUI display
/// (`\\?\UNC\server\share` -> `\\server\share`, `\\?\C:\foo` -> `C:\foo`).
/// Pure display helper: never mutates actual filesystem paths.
pub(crate) fn strip_windows_verbatim_prefix(path: &str) -> std::borrow::Cow<'_, str> {
    if let Some(rest) = path
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| path.strip_prefix(r"\\?\unc\"))
    {
        return std::borrow::Cow::Owned(format!(r"\\{rest}"));
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        return std::borrow::Cow::Borrowed(rest);
    }
    std::borrow::Cow::Borrowed(path)
}

pub(crate) fn ellipsize_tail_glyph(text: &str, width: usize, glyph: GlyphTier) -> String {
    ellipsize_tail_with_marker(text, width, structural_glyph(glyph, '…', '~'))
}

/// Truncate to `width` terminal cells with a trailing ellipsis.
pub(crate) fn ellipsize(text: &str, width: usize) -> String {
    ellipsize_with_marker(text, width, '…')
}

fn ellipsize_with_marker(text: &str, width: usize, marker: char) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_owned();
    }
    let mut result = String::new();
    let mut cells = 0usize;
    for grapheme in text.graphemes(true) {
        let grapheme_width = grapheme.width();
        if cells + grapheme_width > width.saturating_sub(1) {
            break;
        }
        result.push_str(grapheme);
        cells += grapheme_width;
    }
    // Never cut a word in half: when the truncation lands inside a word,
    // retract to the last word boundary so the ellipsis replaces a whole
    // trailing word ("reconnect…", not "reconnect t…"). A single word wider
    // than the budget keeps its mid-word cut.
    if !result.is_empty() && !result.ends_with(char::is_whitespace) {
        let next_is_space = text[result.len()..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace);
        if !next_is_space {
            if let Some(boundary) = result.rfind(char::is_whitespace) {
                result.truncate(boundary);
                result = result.trim_end().to_owned();
            }
        }
    }
    result.push(marker);
    result
}

/// Ellipsize from the front, keeping the **tail** of a message. Failure
/// causes are appended (for example "... configuration error: builder error:
/// relative URL without a base"), so head-truncating an error band discards
/// exactly the actionable part. The leading ellipsis marks the cut.
pub(crate) fn ellipsize_tail(text: &str, width: usize) -> String {
    ellipsize_tail_with_marker(text, width, '…')
}

fn ellipsize_tail_with_marker(text: &str, width: usize, marker: char) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_owned();
    }
    let budget = width.saturating_sub(1); // room for the leading marker
    let mut kept: Vec<&str> = Vec::new();
    let mut cells = 0usize;
    for grapheme in text.graphemes(true).rev() {
        let grapheme_width = grapheme.width();
        if cells + grapheme_width > budget {
            break;
        }
        kept.push(grapheme);
        cells += grapheme_width;
    }
    kept.reverse();
    let mut result = String::from(marker);
    result.push_str(&kept.concat());
    result
}

/// Split a [`crate::keys::key_hint`] string into tiered runs: key caps in the
/// `bright` role (the strongest sanctioned ink, 7:1 on card) and action words
/// muted (spec §6.9). The hint vocabulary is fixed in `keys.rs` as
/// `key action · key action`.
pub(crate) fn key_hint_runs(hint: &str, theme: &Theme) -> Vec<Run> {
    // Chrome polish: the help hint lives at the far right of the bottom status
    // lane, which paints text only on the terminal background.
    let key_style = CellStyle {
        fg: theme.bright,
        bold: true,
        ..CellStyle::default()
    };
    let muted_style = CellStyle {
        fg: theme.on_surface_variant,
        ..CellStyle::default()
    };
    let mut runs = Vec::new();
    let mut first = true;
    for pair in hint.split(" · ") {
        if !first {
            runs.push(Run::new(" · ", muted_style));
        }
        first = false;
        match pair.split_once(' ') {
            Some((key, action)) => {
                runs.push(Run::new(key, key_style));
                runs.push(Run::new(" ", muted_style));
                runs.push(Run::new(action, muted_style));
            }
            None => runs.push(Run::new(pair, key_style)),
        }
    }
    runs
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    Info,
    Pending,
    Success,
    Warning,
    Error,
}

impl NoticeKind {
    fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Pending => "PENDING",
            Self::Success => "OK",
            Self::Warning => "WARN",
            Self::Error => "ERROR",
        }
    }

    fn marker(self, glyph: GlyphTier) -> char {
        match self {
            Self::Info => structural_glyph(glyph, 'ℹ', 'i'),
            Self::Pending => structural_glyph(glyph, '…', '.'),
            Self::Success => structural_glyph(glyph, '✓', '+'),
            Self::Warning => structural_glyph(glyph, '!', '!'),
            Self::Error => structural_glyph(glyph, '✕', 'x'),
        }
    }
}

/// Presentation-only classification. The daemon does not send a severity, so
/// this deliberately stays conservative and never hides the original words.
pub(crate) fn classify_notice(text: &str) -> NoticeKind {
    let lower = text.to_ascii_lowercase();
    // A refusal is a declined action with a reason, not a hard failure
    // (spec §6.2): the refusal family outranks the generic error keywords —
    // a "python_daemon_error: fixture refusal" event names a refusal, so it
    // rides the warning voice, never red.
    if lower.contains("refusal")
        || lower.contains("refused")
        || lower.contains("denied")
        || lower.contains("rejected")
        || lower.contains("policy")
    {
        NoticeKind::Warning
    } else if lower.contains("failed")
        || lower.contains("not requested")
        || lower.contains("not sent")
        || lower.contains("cannot")
        || lower.contains("error")
        || lower.contains("unavailable")
        || lower.contains("did not confirm")
    {
        NoticeKind::Error
    } else if lower.contains("uncertain")
        || lower.contains("closed")
        || lower.contains("disconnected")
    {
        NoticeKind::Warning
    } else if lower.contains("acknowledged")
        || lower.contains("applied")
        || lower.contains("reloaded")
        || lower.contains("cleared")
        || lower.contains("recorded")
    {
        NoticeKind::Success
    } else if lower.contains("requested")
        || lower.contains("pending")
        || lower.contains("waiting")
        || lower.contains("sent")
        || lower.contains("sending")
        || lower.contains("reconnecting")
    {
        NoticeKind::Pending
    } else {
        NoticeKind::Info
    }
}

/// One bounded notice row: severity marker, label, then the sanitized text.
/// Multiline builders are joined so the single-row renderer can never emit a
/// replacement glyph in place of an embedded newline.
pub(crate) fn notice_runs(text: &str, theme: &Theme, glyph: GlyphTier, width: usize) -> Vec<Run> {
    let kind = classify_notice(text);
    // The band fill carries the severity (spec §6.7): a soft wash per family,
    // so a refusal band is distinguishable from card chrome in the same
    // frame. The glyph and word still carry the fact without color.
    let (voice, bg) = match kind {
        NoticeKind::Info => (theme.on_surface, theme.info_soft),
        // M3 Expressive rank 4: pending is a state, not an action — the
        // tertiary notice accent (load-validated on the info wash), never
        // the primary action ink.
        NoticeKind::Pending => (theme.tertiary, theme.info_soft),
        NoticeKind::Success => (theme.success, theme.ok_soft),
        NoticeKind::Warning => (theme.warning, theme.warn_soft),
        NoticeKind::Error => (theme.error, theme.danger_soft),
    };
    let style = CellStyle {
        fg: theme.on_surface,
        bg,
        ..CellStyle::default()
    };
    let label = CellStyle {
        fg: voice,
        bg,
        bold: true,
        ..CellStyle::default()
    };
    // Control bytes are removed, never painted: a notice is a single row and
    // an embedded newline or escape sequence must not become a glyph.
    let flattened = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(if glyph == GlyphTier::Ascii {
            " / "
        } else {
            " · "
        })
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    let prefix = format!(" {} {}  ", kind.marker(glyph), kind.label());
    let prefix_width = prefix.width();
    let body_width = width.saturating_sub(prefix_width);
    vec![
        Run::new(ellipsize_glyph(&prefix, width, glyph), label),
        Run::new(ellipsize_glyph(&flattened, body_width, glyph), style),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ReviewSnapshot, TaskItem};
    use std::time::Duration;

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn band() -> crate::capability::LayoutBand {
        crate::capability::LayoutBand::Regular
    }

    fn width_of(runs: &[Run]) -> usize {
        runs.iter().map(|run| run.text.width()).sum()
    }

    fn text_of(runs: &[Run]) -> String {
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    fn view() -> ViewState {
        let mut view = ViewState::new(80, 24);
        view.model = Some("gemini-3.8-flash-antigravity".into());
        view
    }

    /// Marty UX wave D4: the slim lane keeps the turn word and the context
    /// fact, carries no LINK/TURN/USE/STOP labels, and never exceeds the row.
    #[test]
    fn slim_lane_keeps_the_turn_word_and_context_and_never_exceeds_width() {
        let view = view();
        let runs = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            60,
            &crate::wait::WaitFacts::default(),
        );
        let text = text_of(&runs);
        assert!(text.contains("idle"), "{text}");
        assert!(text.contains("ctx –"), "{text}");
        for label in ["LINK", "TURN", "USE", "STOP"] {
            assert!(!text.contains(label), "slim lane kept {label}: {text}");
        }
        assert!(width_of(&runs) < 60, "slim lane overflowed: {text}");
    }

    /// A settled link is a static fact: plain ink, no color voice. Offline the
    /// lane never claims a live generation state — the word is "link down" in
    /// the error voice for BOTH a reconnecting and a failed link (spec §6.10,
    /// rank 7). The connection label itself is re-homed to the Info tab.
    #[test]
    fn slim_lane_turn_word_earns_voice_only_when_live() {
        let view = view();
        let runs_of = |label: &str| {
            slim_status_runs(
                &view,
                label,
                &theme(),
                GlyphTier::UnicodeSafe,
                0,
                band(),
                200,
                &crate::wait::WaitFacts::default(),
            )
        };
        let connected = runs_of("connected");
        let idle = connected
            .iter()
            .find(|run| run.text == "idle")
            .expect("idle word missing");
        assert_eq!(idle.style.fg, theme().on_surface, "idle used voice ink");

        for label in ["reconnecting 2/6", "disconnected"] {
            let offline = runs_of(label);
            let word = offline
                .iter()
                .find(|run| run.text.contains("link down"))
                .expect("offline word missing");
            assert_eq!(word.style.fg, theme().error, "{label} kept muted");
            assert!(
                !offline.iter().any(|run| run.text.contains("generating")),
                "{label} claimed a live generation state offline"
            );
        }
    }

    /// Marty UX wave D4: view-only ownership is re-homed to the Info tab and
    /// names the owner when the daemon reported one. It never rides the slim
    /// lane, which stays three facts wide.
    #[test]
    fn view_only_ownership_is_rehomed_to_the_info_rows() {
        let mut view = view();
        view.view_only = Some(true);
        view.owner = Some("daemon-owner".into());
        let rows = info_status_rows(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            &crate::wait::WaitFacts::default(),
        );
        assert!(rows.contains(&(
            "Ownership".to_owned(),
            "view-only · daemon-owner".to_owned()
        )));
        let lane = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &crate::wait::WaitFacts::default(),
        ));
        assert!(
            !lane.contains("view-only"),
            "slim lane kept ownership: {lane}"
        );
    }

    /// A pending approval is a live turn state: the TURN lane names it with
    /// the warning voice instead of a false idle.
    #[test]
    fn turn_lane_reports_a_pending_approval() {
        let mut view = view();
        view.gate_modal = Some(crate::gate_modal::GateModal::new(
            kepik_types::PendingGate {
                gate_id: "1".into(),
                session_id: "s".into(),
                kind: kepik_types::GateKind::Approval,
                description: "run cargo test".into(),
                call_id: None,
                fingerprint: None,
                preview: None,
                options: Vec::new(),
                multiple: false,
            },
        ));
        let runs = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &crate::wait::WaitFacts::default(),
        );
        let turn = runs
            .iter()
            .find(|run| run.text.contains("approval needed"))
            .expect("approval state missing");
        assert_eq!(turn.style.fg, theme().warning);
    }

    #[test]
    fn the_status_lane_asks_for_an_answer_or_an_approval() {
        use kepik_types::GateKind;
        for (kind, words, other) in [
            (GateKind::Ask, "answer needed", "approval"),
            (GateKind::Approval, "approval needed", "answer"),
        ] {
            let mut view = view();
            view.gate_modal = Some(crate::gate_modal::GateModal::new(
                kepik_types::PendingGate {
                    gate_id: "1".into(),
                    session_id: "s".into(),
                    kind,
                    description: "Which format?".into(),
                    call_id: None,
                    fingerprint: None,
                    preview: None,
                    options: Vec::new(),
                    multiple: false,
                },
            ));
            let facts = crate::wait::WaitFacts::default();
            let (text, _) = turn_status(&view, &theme(), GlyphTier::Ascii, 0, true, &facts);
            assert!(text.contains(words) && !text.contains(other), "{text}");
        }
    }

    /// M3 Expressive rank 4: a sent decision awaiting acknowledgement is a
    /// pending-gate state and wears the tertiary accent, never the primary
    /// action ink (pending is a state, not an action).
    #[test]
    fn pending_gate_decision_sent_wears_the_tertiary_accent() {
        let mut view = view();
        let mut modal = crate::gate_modal::GateModal::new(kepik_types::PendingGate {
            gate_id: "1".into(),
            session_id: "s".into(),
            kind: kepik_types::GateKind::Approval,
            description: "run cargo test".into(),
            call_id: None,
            fingerprint: None,
            preview: None,
            options: Vec::new(),
            multiple: false,
        });
        modal.sending = true;
        view.gate_modal = Some(modal);
        let runs = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &crate::wait::WaitFacts::default(),
        );
        let turn = runs
            .iter()
            .find(|run| run.text.contains("decision sent"))
            .expect("pending-gate state missing");
        assert_eq!(turn.style.fg, theme().tertiary);
        assert_ne!(turn.style.fg, theme().primary);
    }

    /// Dropped facts are announced with an explicit `…+N` chip, never
    /// silently omitted (r10 family). On the slim lane the directory tail is
    /// the fact that goes first when the row is narrow.
    #[test]
    fn dropped_status_facts_are_announced_with_an_overflow_chip() {
        let mut view = view();
        view.cwd = Some("/home/marty/projects/kern/crates/kepik-tui/src".into());
        let runs = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            24,
            &crate::wait::WaitFacts::default(),
        );
        let text = text_of(&runs);
        assert!(
            text.contains("…+"),
            "dropped facts were silent at 24 cols: {text}"
        );
        assert!(
            text.contains("ctx"),
            "the context fact must survive: {text}"
        );
        assert!(width_of(&runs) <= 24, "{text}");
    }

    /// Marty UX wave D4: at Minimal the lane keeps the two facts an operator
    /// needs — the turn word and the context percentage — and drops the
    /// directory tail. The old USE/QUEUE/PLAN facts are not on the lane at all;
    /// they live in the Info tab.
    #[test]
    fn minimal_band_collapses_the_lane_to_essential_facts() {
        let mut view = view();
        view.usage_in = Some(1);
        view.context_observation = Some(crate::state::ContextObservation {
            input_tokens: 1,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
            output_tokens: None,
            context_window: None,
        });
        view.cwd = Some("/home/marty/projects/kern".into());
        view.tasks = vec![crate::state::TaskItem {
            id: None,
            text: "x".into(),
            status: "done".into(),
            done_when: None,
            verification: None,
        }];
        view.queue_depth = 2;
        let text = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            crate::capability::LayoutBand::Minimal,
            200,
            &crate::wait::WaitFacts::default(),
        ));
        for label in ["USE", "QUEUE", "PLAN", "LINK", "TURN", "STOP"] {
            assert!(!text.contains(label), "Minimal kept {label}: {text}");
        }
        assert!(text.contains("idle"), "{text}");
        assert!(text.contains("ctx ?"), "{text}");
        assert!(!text.contains("projects/kern"), "Minimal kept cwd: {text}");
    }

    /// M3 Expressive rank 9: the STOP badge is a contained inverse-pair chip
    /// (fill inverse_surface, bold glyph+word in the stepped inverse voice).
    /// The six legacy tone INTENTS still hold via the single tool_grouping
    /// classifier: done/complete -> Ok (inverse_success), interrupted/
    /// cancelled/budget -> warning (inverse_warning), error -> Failed
    /// (inverse_error). The badge now also carries the family glyph and the
    /// daemon reason verbatim.
    #[test]
    fn stop_badge_tone_follows_the_outcome() {
        let theme = theme();
        // Marty UX wave D4: the badge left the slim lane; the shared builder
        // (`stop_badge_run`) still owns the inverse pair the toast paints and
        // the Info tab reads, so the tone contract is unchanged.
        let badge_of = |reason: &str| stop_badge_run(reason, &theme, GlyphTier::UnicodeSafe);
        // (reason, expected inverse voice, expected family glyph)
        for (reason, voice, glyph) in [
            ("done", theme.inverse_success, "✓"),
            ("complete", theme.inverse_success, "✓"),
            ("interrupted", theme.inverse_warning, "⊘"),
            ("cancelled", theme.inverse_warning, "⊘"),
            ("budget", theme.inverse_warning, "!"),
            ("error", theme.inverse_error, "✕"),
        ] {
            let badge = badge_of(reason);
            assert_eq!(badge.style.bg, theme.inverse_surface, "{reason} fill");
            assert_eq!(badge.style.fg, voice, "{reason} inverse voice");
            assert!(badge.style.bold, "{reason} must be bold");
            assert!(badge.text.contains(glyph), "{reason} glyph: {}", badge.text);
            assert!(
                badge.text.contains(&format!("STOP {reason}")),
                "{reason} verbatim word: {}",
                badge.text
            );
        }
    }

    /// M3 Expressive rank 9 — ONE outcome truth: the badge classifier IS the
    /// tool_grouping classifier for the shared vocabulary, so the badge and
    /// the tool cards can never disagree. Refused/timeout/uncertain route to
    /// the WARNING inverse voice, never success and never a false red.
    #[test]
    fn stop_badge_shares_the_tool_grouping_classifier() {
        let theme = theme();
        for reason in [
            "done",
            "complete",
            "succeeded",
            "ok",
            "error",
            "failed",
            "refused",
            "denied",
            "rejected",
            "timeout",
            "timed_out",
            "interrupted",
            "cancelled",
            "uncertain",
            "unknown",
            "budget",
        ] {
            let badge = stop_badge_run(reason, &theme, GlyphTier::UnicodeSafe);
            let outcome = crate::tool_grouping::classify_status(Some(reason));
            assert_eq!(
                badge.style.fg,
                outcome.inverse_voice(&theme),
                "{reason}: badge voice diverged from tool_grouping Outcome"
            );
            assert!(
                badge.text.contains(outcome.glyph(GlyphTier::UnicodeSafe)),
                "{reason}: badge glyph diverged from Outcome"
            );
            // The warning families never wear success or error ink.
            if matches!(
                outcome,
                crate::tool_grouping::Outcome::Refused
                    | crate::tool_grouping::Outcome::Stopped
                    | crate::tool_grouping::Outcome::Timeout
                    | crate::tool_grouping::Outcome::Uncertain
            ) {
                assert_eq!(badge.style.fg, theme.inverse_warning, "{reason}");
                assert_ne!(badge.style.fg, theme.inverse_success, "{reason}");
                assert_ne!(badge.style.fg, theme.inverse_error, "{reason}");
            }
        }
    }

    /// M3 Expressive rank 9 — INTENTIONAL behavior difference (regression
    /// evidence per AGENTS.md: Python is an oracle, not a bug-for-bug target).
    /// The legacy badge painted every unrecognized reason with the ERROR ink
    /// (`_ => error`). An unknown reason is NOT a confirmed failure, so it now
    /// routes to Uncertain / the WARNING inverse voice. This test pins the
    /// fix: a novel daemon word must never wear the false red failure voice.
    #[test]
    fn unrecognized_stop_reason_is_uncertain_not_a_false_failure() {
        let theme = theme();
        for reason in ["some_novel_daemon_word", "weird", "unverified", ""] {
            let badge = stop_badge_run(reason, &theme, GlyphTier::UnicodeSafe);
            assert_eq!(
                crate::tool_grouping::classify_status(Some(reason)),
                crate::tool_grouping::Outcome::Uncertain,
                "{reason:?} must classify Uncertain"
            );
            assert_eq!(badge.style.fg, theme.inverse_warning, "{reason:?}");
            assert_ne!(
                badge.style.fg, theme.inverse_error,
                "{reason:?} wore the legacy false-failure red"
            );
        }
    }

    #[test]
    fn slim_lane_drops_the_directory_before_the_context_and_turn_word() {
        let mut view = view();
        view.usage_in = Some(12);
        view.usage_out = Some(34);
        view.usage_requests = Some(2);
        view.context_observation = Some(crate::state::ContextObservation {
            input_tokens: 12,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
            output_tokens: Some(34),
            context_window: None,
        });
        view.tasks = vec![TaskItem {
            id: None,
            text: "x".into(),
            status: "done".into(),
            done_when: None,
            verification: None,
        }];
        view.review = Some(ReviewSnapshot {
            verdict: "continue".into(),
            reason: String::new(),
            next_step: String::new(),
            review_error: None,
        });
        view.stop_reason = Some("interrupted".into());
        view.cwd = Some("/home/marty/projects/kern/crates/kepik-tui".into());
        let wide = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &crate::wait::WaitFacts::default(),
        );
        let wide_text = text_of(&wide);
        assert!(wide_text.contains("idle"), "{wide_text}");
        assert!(wide_text.contains("ctx ?"), "{wide_text}");
        assert!(wide_text.contains("crates/kepik-tui"), "{wide_text}");
        // The optional metrics left the lane entirely; the Info tab owns them.
        for label in ["USE", "PLAN", "REVIEW", "STOP"] {
            assert!(!wide_text.contains(label), "lane kept {label}: {wide_text}");
        }

        let narrow = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            24,
            &crate::wait::WaitFacts::default(),
        );
        let narrow_text = text_of(&narrow);
        assert!(narrow_text.contains("idle"), "{narrow_text}");
        assert!(narrow_text.contains("ctx"), "{narrow_text}");
        assert!(
            !narrow_text.contains("crates/kepik-tui"),
            "the directory must drop before the context fact: {narrow_text}"
        );
        assert!(width_of(&narrow) < 24, "lane overflowed: {narrow_text}");
    }

    /// Marty UX wave D4: the exact legacy fragments survive the move into the
    /// Info tab — "TURN   idle" keeps its label space plus the value's leading
    /// pair, and the link/plan/new-content facts keep their words.
    #[test]
    fn info_rows_preserve_exact_legacy_fragments() {
        let mut view = view();
        view.pending_new_content = 3;
        view.usage_in = Some(12);
        view.usage_out = Some(34);
        view.usage_requests = Some(2);
        view.tasks = vec![TaskItem {
            id: None,
            text: "x".into(),
            status: "done".into(),
            done_when: None,
            verification: None,
        }];
        let rows = info_status_rows(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            &crate::wait::WaitFacts::default(),
        );
        assert!(rows.contains(&("Link".to_owned(), "connected".to_owned())));
        assert!(
            rows.contains(&("Turn".to_owned(), "TURN   idle".to_owned())),
            "the exact legacy TURN bytes were lost: {rows:?}"
        );
        assert!(rows.contains(&("New content".to_owned(), "3".to_owned())));
        assert!(rows.contains(&("Plan".to_owned(), "1/1".to_owned())));
        // The slim lane carries none of the retired status labels — but the
        // new-content ACTION hint stays (it names the key that returns to the
        // latest rows, so it is an action, not a label).
        let lane = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &crate::wait::WaitFacts::default(),
        ));
        for label in ["LINK", "TURN", "USE", "PLAN", "STOP"] {
            assert!(!lane.contains(label), "slim lane kept {label}: {lane}");
        }
        assert!(
            lane.contains("NEW 3 · Ctrl-End latest"),
            "the new-content action hint left the lane: {lane}"
        );
    }

    #[test]
    fn notices_are_classified_and_multiline_text_is_flattened() {
        assert_eq!(
            classify_notice("model change acknowledged"),
            NoticeKind::Success
        );
        assert_eq!(
            classify_notice("model catalog failed: HTTP 503"),
            NoticeKind::Error
        );
        assert_eq!(
            classify_notice("model catalog requested"),
            NoticeKind::Pending
        );
        assert_eq!(classify_notice("delivery uncertain"), NoticeKind::Warning);
        // A refusal names a declined action, never a hard failure: even when
        // the daemon event class spells "error", the refusal family keeps the
        // warning voice (spec §6.2).
        assert_eq!(
            classify_notice("python_daemon_error: fixture refusal"),
            NoticeKind::Warning
        );
        assert_eq!(
            classify_notice("tool denied by policy"),
            NoticeKind::Warning
        );
        // A lost link is a warning in progress, never "pending": the pending
        // label beside the word "disconnected" contradicts itself.
        assert_eq!(
            classify_notice("disconnected; session outcome unchanged · reconnecting"),
            NoticeKind::Warning
        );
        assert_eq!(classify_notice("theme reloaded"), NoticeKind::Success);

        let runs = notice_runs(
            "plan: daemon has not reported tasks\n  active: reading\n  done: write",
            &theme(),
            GlyphTier::UnicodeSafe,
            100,
        );
        let text = text_of(&runs);
        assert!(text.contains("INFO"), "{text}");
        assert!(!text.contains('\u{fffd}'), "{text}");
        assert!(
            text.contains("plan: daemon has not reported tasks · active: reading"),
            "{text}"
        );
    }

    #[test]
    fn notice_errors_use_an_error_marker_and_label() {
        let runs = notice_runs(
            "model catalog failed: timeout",
            &theme(),
            GlyphTier::Ascii,
            80,
        );
        let text = text_of(&runs);
        assert!(text.contains("x ERROR"), "{text}");
        assert!(text.contains("model catalog failed"), "{text}");
    }

    #[test]
    fn notices_never_exceed_the_row_width() {
        let long = "x".repeat(500);
        let runs = notice_runs(&long, &theme(), GlyphTier::UnicodeSafe, 40);
        assert!(width_of(&runs) <= 40, "{}", width_of(&runs));
        let text = text_of(&runs);
        assert!(text.ends_with('…'), "{text}");
    }

    #[test]
    fn ellipsize_respects_cell_width_for_wide_glyphs() {
        assert_eq!(ellipsize("abcdef", 4), "abc…");
        assert_eq!(ellipsize("界界界", 4), "界…");
        assert_eq!(ellipsize("ok", 4), "ok");
    }

    /// Chrome polish: the fact lane is text only on the terminal background.
    /// Every run keeps `Color::Reset` as its background while preserving wait
    /// glyph+word legibility and M3E foreground inks.
    #[test]
    fn fact_lane_paints_no_background_fill() {
        for glyph in [GlyphTier::UnicodeSafe, GlyphTier::Ascii] {
            let mut view = view();
            view.cwd = Some("/home/marty/projects/kern".into());
            view.pending_new_content = 3;
            let runs = slim_status_runs(
                &view,
                "connected",
                &theme(),
                glyph,
                0,
                band(),
                80,
                &crate::wait::WaitFacts::default(),
            );
            for run in &runs {
                assert_eq!(
                    run.style.bg,
                    crossterm::style::Color::Reset,
                    "fact run {:?} painted a background",
                    run.text
                );
            }
            assert!(text_of(&runs).contains("idle"));
        }
        let mut generating = view();
        generating.generation = crate::state::GenerationState::Generating;
        let runs = slim_status_runs(
            &generating,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            80,
            &facts(0, false, None, None),
        );
        assert_eq!(turn_run(&runs, "generating").style.fg, theme().primary);
        assert!(runs
            .iter()
            .all(|run| run.style.bg == crossterm::style::Color::Reset));
    }

    /// Chrome polish: the help hint moved out of the composer to the bottom
    /// status lane, so its runs carry no background fill.
    #[test]
    fn key_hint_runs_paint_no_background() {
        let theme = theme();
        let hint = crate::keys::key_hint(80, false);
        let runs = key_hint_runs(hint, &theme);
        assert_eq!(text_of(&runs), hint);
        for run in &runs {
            assert_eq!(
                run.style.bg,
                crossterm::style::Color::Reset,
                "hint run {:?} painted a background",
                run.text
            );
        }
    }

    /// Tiered hints: key caps in the strong ink (bold), action words muted,
    /// and the emitted width must match the source hint exactly.
    #[test]
    fn key_hints_split_into_key_and_action_runs_without_changing_text() {
        let theme = theme();
        let hint = crate::keys::key_hint(80, false);
        let runs = key_hint_runs(hint, &theme);
        let joined = text_of(&runs);
        assert_eq!(joined, hint, "tiering changed the hint text");
        assert!(
            runs.iter()
                .any(|run| run.text == "F1" && run.style.bold && run.style.fg == theme.bright),
            "key caps not emphasized: {joined}"
        );
        assert!(
            runs.iter()
                .any(|run| run.text == "help" && run.style.fg == theme.on_surface_variant),
            "actions not muted: {joined}"
        );
    }

    /// Marty UX wave D4 replaces the retired "TURN " badge-label contract: the
    /// slim lane paints NO label at all, so there is no tertiary badge ink to
    /// borrow. What survives is the discipline — a settled lane is plain body
    /// ink (never a voice), and only a live machine wait earns the primary
    /// action voice. The exact `TURN ` bytes now live in the Info tab.
    #[test]
    fn slim_lane_paints_no_badge_label_and_keeps_ink_discipline() {
        let theme = theme();
        let runs = slim_status_runs(
            &view(),
            "connected",
            &theme,
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &crate::wait::WaitFacts::default(),
        );
        assert!(
            !runs.iter().any(|run| run.text.contains("TURN")),
            "the slim lane must not paint a TURN label: {}",
            text_of(&runs)
        );
        let idle = runs
            .iter()
            .find(|run| run.text == "idle")
            .expect("idle word missing");
        assert_eq!(idle.style.fg, theme.on_surface, "settled lane used a voice");
        assert_ne!(idle.style.fg, theme.primary, "idle borrowed the action ink");

        let mut generating = view();
        generating.generation = crate::state::GenerationState::Generating;
        let live = slim_status_runs(
            &generating,
            "connected",
            &theme,
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(0, true, None, None),
        );
        let word = turn_run(&live, "generating");
        assert_eq!(word.style.fg, theme.primary, "live wait kept muted");
    }

    /// M3 Expressive rank 4: a pending notice accent is the tertiary voice,
    /// not the primary action ink — pending is a state, not an action.
    #[test]
    fn pending_notice_accent_is_not_the_primary_action_ink() {
        let theme = theme();
        let runs = notice_runs(
            "decision sent · awaiting acknowledgement",
            &theme,
            GlyphTier::UnicodeSafe,
            80,
        );
        assert_eq!(
            classify_notice("decision sent · awaiting acknowledgement"),
            NoticeKind::Pending
        );
        let label = &runs[0];
        assert!(label.text.contains("PENDING"), "{}", label.text);
        assert_ne!(
            label.style.fg, theme.primary,
            "pending notice borrowed the primary action ink"
        );
        assert!(label.style.bold, "notice label keeps its emphasized weight");
    }

    // ---- M3 Expressive rank 7: wait-class policy ----

    fn turn_run<'a>(runs: &'a [Run], word: &str) -> &'a Run {
        runs.iter()
            .find(|run| run.text.contains(word))
            .unwrap_or_else(|| panic!("TURN word {word:?} missing: {}", text_of(runs)))
    }

    #[test]
    fn retry_label_yields_to_offline_and_tool_status() {
        let mut view = view();
        view.set_generation(crate::state::GenerationState::Waiting);
        view.provider_retry = Some(crate::service::ProviderRetry {
            class: crate::service::RetryClass::Server,
            attempt: 7,
            delay_ms: 16_000,
        });
        let label = |connected, tools| {
            turn_status(
                &view,
                &theme(),
                GlyphTier::Ascii,
                0,
                connected,
                &facts(tools, false, None, None),
            )
            .0
        };
        assert!(label(true, 0).contains("Service busy, trying again in 16 s (attempt 7)"));
        assert!(label(false, 0).contains("link down"));
        assert!(label(true, 1).contains("running tool"));
        // A narrow lane still says when the next attempt starts.
        view.provider_retry.as_mut().unwrap().class = crate::service::RetryClass::Timeout;
        let wait = facts(0, false, None, None);
        let ascii = GlyphTier::Ascii;
        let lane = |width| {
            let theme = theme();
            text_of(&slim_status_runs(
                &view,
                "connected",
                &theme,
                ascii,
                0,
                band(),
                width,
                &wait,
            ))
        };
        assert!(
            lane(71).contains("trying again in 16 s | ctx"),
            "{}",
            lane(71)
        );
        assert!(
            lane(110).contains("in 16 s (attempt 7) | ctx"),
            "{}",
            lane(110)
        );
    }

    fn facts(
        running_tools: usize,
        spinner_live: bool,
        elapsed: Option<std::time::Duration>,
        stalled: Option<std::time::Duration>,
    ) -> crate::wait::WaitFacts {
        crate::wait::WaitFacts {
            running_tools,
            spinner_live,
            elapsed,
            stalled,
        }
    }

    /// The core lie rank 7 fixes: a down link must replace the live generation
    /// word with a frozen "link down" in the error voice, never keep spinning.
    #[test]
    fn offline_link_down_replaces_the_live_word_with_error_voice() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Generating;
        let runs = slim_status_runs(
            &view,
            "disconnected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(0, false, None, None),
        );
        let text = text_of(&runs);
        assert!(text.contains("link down"), "{text}");
        assert!(
            !text.contains("generating"),
            "offline kept a live word: {text}"
        );
        let turn = turn_run(&runs, "link down");
        assert_eq!(turn.style.fg, theme().error);
        assert!(turn.text.contains('⚠'), "offline lost its glyph: {text}");
    }

    /// A live turn with unresolved tools names the tool wait (a new word) in
    /// the primary voice, with the static ◌ glyph when motion is frozen.
    #[test]
    fn tool_wait_names_running_tool_with_primary_voice() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Generating;
        let runs = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(2, false, None, None),
        );
        let turn = turn_run(&runs, "running tool");
        assert_eq!(turn.style.fg, theme().primary);
        assert!(
            turn.text.contains('◌'),
            "tool wait lost its glyph: {}",
            turn.text
        );
    }

    /// When ambient motion is allowed, live machine waits paint the braille
    /// loop (phase 0 here) instead of the static ◌.
    #[test]
    fn live_spinner_paints_braille_for_thinking_and_tool() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Waiting;
        let thinking = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(0, true, None, None),
        );
        assert!(turn_run(&thinking, "waiting for response")
            .text
            .contains('⠋'));
        let tool = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(1, true, None, None),
        );
        assert!(turn_run(&tool, "running tool").text.contains('⠋'));
    }

    /// Deterministic / reduced-motion / motion-off paint the static glyphs
    /// byte-identical to the legacy frames: Thinking/Tool ◌, Streaming ⠋
    /// (phase 0), GateAck no glyph.
    #[test]
    fn frozen_motion_keeps_the_legacy_static_glyphs() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Waiting;
        let thinking = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(0, false, None, None),
        ));
        assert!(thinking.contains("◌ waiting for response"), "{thinking}");
        view.generation = crate::state::GenerationState::Generating;
        let streaming = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(0, false, None, None),
        ));
        assert!(streaming.contains("⠋ generating"), "{streaming}");
    }

    /// Elapsed and stalled are additive priority-5 facts; the stall fact wears
    /// the warning voice (uncertain), never success. Default facts omit both.
    #[test]
    fn elapsed_and_stalled_facts_paint_then_omit_by_default() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Generating;
        // Marty UX wave D4: the honest client-observed wait facts are re-homed
        // to the Info tab; the slim lane carries only a short cue.
        let with_facts = info_status_rows(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            &facts(
                0,
                true,
                Some(std::time::Duration::from_secs(3)),
                Some(std::time::Duration::from_secs(12)),
            ),
        );
        assert!(with_facts.contains(&("Wait".to_owned(), "wait 3s".to_owned())));
        assert!(with_facts.contains(&("Stall".to_owned(), "no updates 12s".to_owned())));
        // The stall is an uncertain fact, never a success claim.
        let stall = with_facts
            .iter()
            .find(|(label, _)| label == "Stall")
            .expect("stall row missing");
        assert!(stall.1.contains("no updates"), "{stall:?}");
        assert!(!stall.1.contains("done"), "{stall:?}");

        let default = info_status_rows(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            &crate::wait::WaitFacts::default(),
        );
        assert!(
            !default.iter().any(|(label, _)| label == "Wait"),
            "default facts leaked elapsed: {default:?}"
        );
        assert!(
            !default.iter().any(|(label, _)| label == "Stall"),
            "default facts leaked stall: {default:?}"
        );
        // The slim lane names silence but leaves both durations to Info.
        let lane = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &facts(
                0,
                true,
                Some(std::time::Duration::from_secs(3)),
                Some(std::time::Duration::from_secs(12)),
            ),
        ));
        assert!(!lane.contains("wait "), "lane leaked elapsed: {lane}");
        assert!(
            lane.contains("no updates"),
            "lane lost the stall cue: {lane}"
        );
        assert!(!lane.contains("12s"), "lane leaked duration: {lane}");
    }

    /// The narrow lane keeps the context and short silence cue without durations.
    #[test]
    fn minimal_band_keeps_the_short_cue_without_durations() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Generating;
        let text = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            crate::capability::LayoutBand::Minimal,
            28,
            &facts(
                0,
                true,
                Some(std::time::Duration::from_secs(3)),
                Some(std::time::Duration::from_secs(12)),
            ),
        ));
        assert!(!text.contains("wait "), "{text}");
        assert!(text.contains("no updates"), "{text}");
        assert!(text.contains("ctx –"), "{text}");
        assert!(!text.contains("12s"), "{text}");
    }

    /// Monochrome / Ascii survival: every wait class keeps a glyph AND a word,
    /// so meaning never depends on color. Ascii uses o / * / ! fallbacks.
    #[test]
    fn ascii_tier_wait_class_survives_as_glyph_plus_word() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Waiting;
        let thinking = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::Ascii,
            0,
            band(),
            200,
            &facts(0, false, None, None),
        ));
        assert!(thinking.contains("o waiting for response"), "{thinking}");
        let tool = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::Ascii,
            0,
            band(),
            200,
            &facts(1, false, None, None),
        ));
        assert!(tool.contains("o running tool"), "{tool}");
        view.generation = crate::state::GenerationState::Generating;
        let streaming = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::Ascii,
            0,
            band(),
            200,
            &facts(0, true, None, None),
        ));
        // Ascii never animates: the spinner glyph is a static '*'.
        assert!(streaming.contains("* generating"), "{streaming}");
        let offline = text_of(&slim_status_runs(
            &view,
            "disconnected",
            &theme(),
            GlyphTier::Ascii,
            0,
            band(),
            200,
            &facts(0, false, None, None),
        ));
        assert!(offline.contains("! link down"), "{offline}");
    }

    #[test]
    fn chrome_regression_40_columns_keep_context_and_announce_hidden_facts() {
        let mut view = view();
        let mut modal = crate::gate_modal::GateModal::new(kepik_types::PendingGate {
            gate_id: "gate".into(),
            session_id: "session".into(),
            kind: kepik_types::GateKind::Approval,
            description: "Review changes".into(),
            call_id: None,
            fingerprint: None,
            preview: None,
            options: Vec::new(),
            multiple: false,
        });
        modal.sending = true;
        view.gate_modal = Some(modal);
        view.pending_new_content = 123;
        view.cwd = Some("workspace/project".into());

        for (glyph, context, overflow) in [
            (GlyphTier::UnicodeSafe, "ctx –", "…+2"),
            (GlyphTier::Ascii, "ctx -", ".+2"),
        ] {
            let runs = slim_status_runs(
                &view,
                "connected",
                &theme(),
                glyph,
                0,
                LayoutBand::live(40, 24),
                40,
                &facts(0, true, None, None),
            );
            let text = text_of(&runs);
            assert!(width_of(&runs) <= 40, "fact lane overflowed: {text}");
            for expected in ["decision sent", context, overflow] {
                assert!(text.contains(expected), "missing {expected:?}: {text}");
            }
            assert!(!text.contains("workspace/project"), "{text}");
            assert!(!text.contains("NEW"), "{text}");
            if glyph == GlyphTier::Ascii {
                assert!(text.is_ascii(), "{text}");
            }
        }
    }

    #[test]
    fn chrome_regression_80_columns_fit_the_directory_tail_before_the_right_edge() {
        let mut view = view();
        view.generation = crate::state::GenerationState::Generating;
        view.pending_new_content = 123;
        // Whole-fact dropping previously discarded this useful checkout tail.
        view.cwd = Some(format!("{}checkout", "x".repeat(23)));
        let render = |view: &ViewState| {
            slim_status_runs(
                view,
                "connected",
                &theme(),
                GlyphTier::UnicodeSafe,
                0,
                LayoutBand::live(80, 24),
                80,
                &facts(0, true, None, None),
            )
        };

        for directory in [
            view.cwd.clone().unwrap(),
            format!("{}/界/cafe\u{301}-checkout", "ancestor/".repeat(20)),
        ] {
            view.cwd = Some(directory);
            let runs = render(&view);
            let text = text_of(&runs);
            assert!(width_of(&runs) <= 80, "fact lane overflowed: {text}");
            for expected in ["generating", "ctx –", "NEW 123 · Ctrl-End latest", "…"] {
                assert!(text.contains(expected), "missing {expected:?}: {text}");
            }
            assert!(text.ends_with("checkout"), "directory tail lost: {text}");
            if view.cwd.as_deref().unwrap().contains('界') {
                assert!(text.ends_with("界/cafe\u{301}-checkout"), "{text}");
            }
        }
    }

    #[test]
    fn chrome_regression_status_width_matrix_preserves_context_and_sanitizes_cwd() {
        let theme = theme();
        for glyph in [GlyphTier::Ascii, GlyphTier::UnicodeSafe] {
            for generation in [
                crate::state::GenerationState::Idle,
                crate::state::GenerationState::Waiting,
                crate::state::GenerationState::Generating,
                crate::state::GenerationState::Suspended,
                crate::state::GenerationState::Error,
            ] {
                let mut view = view();
                view.generation = generation;
                view.pending_new_content = usize::MAX;
                view.cwd = Some(format!(
                    "{}/界/cafe\u{301}\ncheckout\t",
                    "ancestor/".repeat(20)
                ));
                for width in 0..=160 {
                    let runs = slim_status_runs(
                        &view,
                        "connected",
                        &theme,
                        glyph,
                        0,
                        LayoutBand::live(width as u16, 24),
                        width,
                        &facts(0, true, None, None),
                    );
                    let text = text_of(&runs);
                    assert!(width_of(&runs) <= width, "{width}: {text}");
                    assert!(!text.chars().any(char::is_control), "{width}: {text}");
                    if width >= 20 {
                        let context = if glyph == GlyphTier::Ascii {
                            "ctx -"
                        } else {
                            "ctx –"
                        };
                        assert!(text.contains(context), "{width}: {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn chrome_regression_ascii_notice_keeps_utf8_payload_and_fits_all_widths() {
        let payload =
            "retry pending\n  café 界 and more text that should truncate at forty columns";
        let theme = theme();
        for width in 0..=80 {
            let runs = notice_runs(payload, &theme, GlyphTier::Ascii, width);
            assert!(width_of(&runs) <= width, "overflow at {width}: {runs:?}");
        }
        let text = text_of(&notice_runs(payload, &theme, GlyphTier::Ascii, 40));
        assert!(text.starts_with(" . PENDING  "), "{text}");
        assert!(text.contains("retry pending / café 界"), "{text}");
        assert!(text.ends_with('~'), "{text}");
        assert!(!text.contains(['·', '…']), "{text}");
    }

    // ---- w28-tui-chrome-stall: the calm stall escalation ----

    fn live_view() -> ViewState {
        let mut view = view();
        view.generation = crate::state::GenerationState::Generating;
        view
    }

    /// The escalation is an ADDITIVE fact in the existing lane: the real wait
    /// class keeps its word, the stall adds an uncertain label, and the
    /// whole run stays text-only (no fill, no corner, no percentage).
    #[test]
    fn stall_escalation_adds_a_calm_word_without_a_fill_or_a_percentage() {
        let view = live_view();
        let stalled = facts(
            0,
            true,
            Some(Duration::from_secs(11)),
            Some(Duration::from_secs(11)),
        );
        let runs = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &stalled,
        );
        let text = text_of(&runs);
        assert!(
            text.contains("generating"),
            "the real class was replaced: {text}"
        );
        assert!(text.contains("no updates"), "no escalation: {text}");
        assert!(
            !text.contains('%'),
            "the lane invented a percentage: {text}"
        );
        assert!(!text.contains('└') && !text.contains('┘'), "{text}");
        for run in &runs {
            assert_eq!(
                run.style.bg,
                crossterm::style::Color::Reset,
                "the lane painted a fill behind {:?}",
                run.text
            );
        }
        let escalation = turn_run(&runs, "no updates");
        assert_eq!(
            escalation.style.fg,
            theme().warning,
            "the uncertain stall fact lost its warning voice"
        );
        // Never a failure claim.
        for forbidden in ["error", "failed", "done", "complete"] {
            assert!(!text.contains(forbidden), "{forbidden} in {text}");
        }
    }

    /// Default facts (deterministic capture, idle, or a gate) never carry the
    /// escalation; a human gate is not a machine stall.
    #[test]
    fn stall_escalation_requires_a_live_machine_wait_and_live_facts() {
        let stalled = facts(0, true, None, Some(Duration::from_secs(30)));
        let lane = |view: &ViewState| {
            text_of(&slim_status_runs(
                view,
                "connected",
                &theme(),
                GlyphTier::UnicodeSafe,
                0,
                band(),
                200,
                &stalled,
            ))
        };
        // Deterministic facts never reach the lane with a stalled value, but a
        // static renderer that omits them must also never add the escalation.
        let default_lane = slim_status_runs(
            &view(),
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &crate::wait::WaitFacts::default(),
        );
        let idle = turn_run(&default_lane, "idle");
        assert!(!idle.text.contains("no updates"));
        assert!(
            !lane(&view()).contains("no updates"),
            "idle painted a stall"
        );
        // Offline is not a machine wait: we cannot see the daemon at all.
        let mut offline = live_view();
        offline.generation = crate::state::GenerationState::Generating;
        let offline_lane = text_of(&slim_status_runs(
            &offline,
            "disconnected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &stalled,
        ));
        assert!(!offline_lane.contains("no updates"), "{offline_lane}");
    }

    /// ASCII / monochrome survival: the escalation is a label pair.
    #[test]
    fn stall_escalation_is_ascii_safe() {
        let view = live_view();
        let text = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::Ascii,
            0,
            band(),
            200,
            &facts(0, true, None, Some(Duration::from_secs(12))),
        ));
        assert!(text.contains("no updates"), "{text}");
        assert!(text.is_ascii(), "{text}");
    }

    /// The escalation rides the optional-fact budget: when the row cannot hold
    /// it, it is dropped WHOLE (and counted by the overflow chip) instead of
    /// being truncated mid-word or pushing the facts off the row.
    #[test]
    fn stall_escalation_is_dropped_whole_on_a_narrow_row() {
        let view = live_view();
        let stalled = facts(0, true, None, Some(Duration::from_secs(12)));
        for width in 0..=80 {
            let runs = slim_status_runs(
                &view,
                "connected",
                &theme(),
                GlyphTier::UnicodeSafe,
                0,
                band(),
                width,
                &stalled,
            );
            let text = text_of(&runs);
            assert!(width_of(&runs) <= width, "{width}: overflow {text:?}");
            // The escalation is dropped WHOLE or painted WHOLE: a cut word
            // ("stall" without its ending) would be a lie about the fact.
            assert!(
                !text.contains("no up") || text.contains("no updates"),
                "{width}: truncated escalation {text:?}"
            );
            assert!(!text.chars().any(char::is_control), "{width}: {text:?}");
        }
    }

    /// The Info tab keeps the exact duration while the lane carries only the
    /// escalation word, so the two readers of one `wait.rs` fact never repeat
    /// each other's wording or disagree.
    #[test]
    fn lane_escalation_and_info_duration_share_one_fact() {
        let view = live_view();
        let stalled = facts(
            0,
            true,
            Some(Duration::from_secs(4)),
            Some(Duration::from_secs(12)),
        );
        let lane = text_of(&slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            200,
            &stalled,
        ));
        assert!(
            lane.contains("no updates") && !lane.contains("12s"),
            "{lane}"
        );
        let rows = info_status_rows(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            &stalled,
        );
        assert!(rows.contains(&("Stall".to_owned(), "no updates 12s".to_owned())));
        assert!(rows.contains(&("Wait".to_owned(), "wait 4s".to_owned())));
    }

    #[test]
    fn strip_windows_verbatim_prefix_cleans_display_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\Users\Dysis\Documents\Projects\kepik"),
            r"C:\Users\Dysis\Documents\Projects\kepik"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\server\share\dir"),
            r"\\server\share\dir"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\unc\server\share"),
            r"\\server\share"
        );
        assert_eq!(
            strip_windows_verbatim_prefix("/home/marty/kepik"),
            "/home/marty/kepik"
        );
    }

    #[test]
    fn status_bar_strips_windows_verbatim_prefix_from_cwd() {
        let mut view = live_view();
        view.cwd = Some(r"\\?\C:\Users\Dysis\Documents\Projects\kepik".to_owned());
        let runs = slim_status_runs(
            &view,
            "connected",
            &theme(),
            GlyphTier::UnicodeSafe,
            0,
            band(),
            120,
            &facts(0, false, None, None),
        );
        let text = text_of(&runs);
        assert!(!text.contains(r"\\?\"), "verbatim prefix leaked: {text:?}");
        assert!(
            text.contains(r"Projects\kepik"),
            "workspace path missing: {text:?}"
        );
    }
}

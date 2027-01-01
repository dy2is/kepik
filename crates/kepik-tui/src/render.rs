use crate::capability::{CapabilityProfile, ColorTier, GlyphTier};
use crate::composer::{ComposerDraft, ComposerGeometry};
use crate::state::{GenerationState, ScrollbarGeometry, ViewState, LATEST_ERROR_MAX};
use crate::surface::{
    cluster_end, is_printable_ascii, layout_text, paint_row, structural_glyph, CellContent,
    CellState, CellStyle, GraphemeText, Surface,
};
use crate::theme::Theme;
use crossterm::{
    cursor, queue,
    style::{Attribute, Color, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor},
    terminal::{Clear, ClearType},
};
use std::io::{self, Write};
use unicode_width::UnicodeWidthStr;

const FOCUS_MAX_TRANSCRIPT_LINES: usize = 6;
const FOCUS_MAX_ACTIVITY_ROWS: usize = 4;
const FOCUS_MAX_TASK_ROWS: usize = 4;
const FOCUS_TEXT_MAX_CHARS: usize = 72;
const FOCUS_MAX_SURFACE_LINES: usize = 18;

/// The static full gate scrim blend (percent of the darkest neutral rung).
/// The motion kernel animates 0..=FULL_SCRIM on an effects spring; the
/// deterministic policy snaps to FULL_SCRIM, keeping legacy bytes exact.
pub(crate) const FULL_SCRIM: u16 = 35;

/// Rank 8 (8b): the pending rail voice the resolution ghost eases FROM. It
/// delegates to `GateExit::pending_voice` — the SAME source the app's LUT
/// lookup uses, keyed like the store (raw theme colors, never the quantized
/// chip roles) — so the paint and the app can never disagree on any capability
/// tier. Approval: warning. Ask: the rank-4 tertiary text (8a.3 replaced the
/// legacy accent rail).
fn exit_rail_from(exit: &crate::gate_modal::GateExit, theme: &crate::theme::Theme) -> Color {
    crate::gate_modal::GateExit::pending_voice(exit.kind.clone(), theme)
}

/// DEC 2026 synchronized update: begin (BSU) / end (ESU). Terminals that
/// implement the mode defer presentation until ESU, so a whole frame lands
/// atomically (tear-free). Unsupported terminals never see these bytes —
/// wrapping is capability-gated at the caller.
const SYNC_BSU: &[u8] = b"\x1b[?2026h";
const SYNC_ESU: &[u8] = b"\x1b[?2026l";

/// The right half touches the filled cell next to it; the left half stays
/// on the terminal background. Its matching half-row cap is `▝`.
fn surface_left_rail(tier: GlyphTier, style: CellStyle) -> CellState {
    let (glyph, bg) = match tier {
        GlyphTier::UnicodeSafe => ('▐', Color::Reset),
        GlyphTier::Ascii => ('|', style.bg),
    };
    CellState {
        content: CellContent::Grapheme(glyph.into()),
        style: CellStyle { bg, ..style },
    }
}

fn paint_composer_footer(row: &mut [CellState], view: &ViewState, theme: &Theme, glyph: GlyphTier) {
    use crate::state::ComposerEffectsPosture;

    let Some(model) = view.model.as_deref() else {
        return;
    };
    let style = CellStyle {
        fg: theme.model_ink,
        bg: theme.surface_container_high,
        ..CellStyle::default()
    };
    let readable = |ink| CellStyle {
        fg: if crate::theme::contrast_ratio(ink, style.bg).is_some_and(|ratio| ratio >= 4.5) {
            ink
        } else {
            style.fg
        },
        ..style
    };
    let separator = match glyph {
        GlyphTier::Ascii => " - ",
        GlyphTier::UnicodeSafe => " · ",
    };
    let separator_style = readable(theme.on_surface_variant);
    let mode = view
        .composer_metadata()
        .map(|metadata| match metadata.effects_posture {
            ComposerEffectsPosture::Off => {
                // Keep a meaningful part of the model name on narrow terminals.
                let label = if "Effects off".len() + separator.width() + model.width().min(8)
                    <= row.len()
                {
                    "Effects off"
                } else {
                    "Off"
                };
                (label, separator_style)
            }
            ComposerEffectsPosture::Staged => ("Manual", readable(theme.primary)),
            ComposerEffectsPosture::Project => ("Auto", readable(theme.primary)),
            ComposerEffectsPosture::Machine => ("Full", readable(theme.tertiary)),
        });
    let start_width = mode.map_or(0, |(label, _)| label.width() + separator.width());
    let effort = view
        .composer_metadata()
        .and_then(|metadata| metadata.planned_effort)
        .map(crate::state::ComposerEffort::label)
        .filter(|effort| {
            start_width + model.width() + separator.width() + effort.width() <= row.len()
        });
    let runs = [
        mode,
        mode.map(|_| (separator, separator_style)),
        Some((model, style)),
        effort.map(|_| (separator, separator_style)),
        effort.map(|label| (label, readable(theme.tertiary))),
    ];
    let layout = layout_text(runs.into_iter().flatten(), row.len(), false, None);
    paint_row(row, 0, &layout.rows[0]);
}

/// Copy a projection into the focus surface without treating it as source
/// truth. The surface admits only one physical terminal row per field.
fn focus_text(value: &str, max_chars: usize) -> String {
    let mut result = String::new();
    for character in value.chars().filter(|character| !character.is_control()) {
        if result.chars().count() == max_chars {
            result.push('…');
            break;
        }
        result.push(character);
    }
    result
}

fn focus_generation(view_state: &ViewState, capability: &CapabilityProfile) -> String {
    match view_state.generation {
        GenerationState::Idle => "idle".into(),
        GenerationState::Waiting => "waiting".into(),
        GenerationState::Generating => format!(
            "{} generating",
            structural_glyph(capability.glyph, '◌', 'o')
        ),
        GenerationState::Suspended => "suspended".into(),
        GenerationState::Error => "error".into(),
    }
}

fn activity_failure_status(status: &str) -> bool {
    let normalized = status.trim().to_ascii_lowercase().replace(['-', '_'], " ");
    normalized == "failed"
        || normalized.starts_with("failed ")
        || normalized == "denied"
        || normalized.starts_with("denied ")
        || normalized == "not executed"
        || normalized.starts_with("not executed ")
        || normalized == "outcome unknown"
        || normalized.starts_with("outcome unknown ")
        // These are daemon status spellings used by older tool-result frames.
        || normalized == "error"
        || normalized == "uncertain"
        || normalized == "rejected"
}

fn gate_is_pending(status: Option<&str>) -> bool {
    status.is_some_and(|status| {
        let normalized = status.to_ascii_lowercase();
        normalized.contains("waiting") || normalized.contains("pending")
    })
}

/// Return a small, deliberately lossy reading surface. It takes only already
/// projected fields and the latest rendered transcript rows; it never consults
/// the daemon or changes ViewState. Critical status rows are built before the
/// lower-priority transcript, so truncation cannot hide failure context.
fn focus_lines(view_state: &ViewState, capability: &CapabilityProfile) -> Vec<String> {
    let mut lines = vec!["FOCUS · local summary · /focus restores transcript".to_owned()];

    let mut status = format!("STATUS {}", focus_generation(view_state, capability));
    if view_state.queue_depth > 0 {
        status.push_str(&format!(" · QUEUE {}", view_state.queue_depth));
    }
    if view_state.view_only == Some(true) {
        status.push_str(" · READ ONLY");
    }
    lines.push(status);

    // Gate context is higher priority than the transcript. Prefer the newest
    // pending gate, while retaining the newest resolved/unknown gate as well.
    let latest_gate = view_state
        .entries
        .iter()
        .rev()
        .find(|entry| matches!(entry.kind, crate::state::EntryKind::Gate));
    let pending_gate = view_state.entries.iter().rev().find(|entry| {
        matches!(entry.kind, crate::state::EntryKind::Gate)
            && gate_is_pending(entry.status.as_deref())
    });
    if let Some(gate) = latest_gate {
        let latest = gate.status.as_deref().map_or_else(
            || "unknown".to_owned(),
            |value| focus_text(value, FOCUS_TEXT_MAX_CHARS),
        );
        if let Some(pending) = pending_gate {
            let pending = pending.status.as_deref().map_or_else(
                || "unknown".to_owned(),
                |value| focus_text(value, FOCUS_TEXT_MAX_CHARS),
            );
            lines.push(format!("GATE pending {pending} · latest {latest}"));
        } else {
            lines.push(format!("GATE latest {latest}"));
        }
    }

    if let Some(error) = view_state.latest_error.as_deref() {
        // The reducer bounds this field; bound once more for manually-created
        // ViewState values and keep the error row before all optional details.
        lines.push(format!(
            "ERROR {}",
            focus_text(error, LATEST_ERROR_MAX.min(FOCUS_TEXT_MAX_CHARS))
        ));
    }

    let failed_activities = view_state
        .entries
        .iter()
        .rev()
        .filter(|entry| {
            matches!(entry.kind, crate::state::EntryKind::Activity { .. })
                && entry.status.as_deref().is_some_and(activity_failure_status)
        })
        .collect::<Vec<_>>();
    if !failed_activities.is_empty() {
        lines.push(format!("ACTIVITY FAILURES {}", failed_activities.len()));
        for entry in failed_activities.iter().take(FOCUS_MAX_ACTIVITY_ROWS) {
            let status = entry.status.as_deref().map_or("unknown", str::trim);
            lines.push(format!(
                "  {}",
                focus_text(status, FOCUS_TEXT_MAX_CHARS / 2)
            ));
        }
        let omitted = failed_activities
            .len()
            .saturating_sub(FOCUS_MAX_ACTIVITY_ROWS);
        if omitted > 0 {
            lines.push(format!("  +{omitted} more activity failures"));
        }
    }

    if !view_state.tasks.is_empty() {
        let done = view_state
            .tasks
            .iter()
            .filter(|task| task.status == "done")
            .count();
        let remaining = view_state.tasks.len().saturating_sub(done);
        lines.push(format!(
            "PLAN {done}/{} · {remaining} remaining",
            view_state.tasks.len()
        ));
        // Task text, IDs, verification notes, and done-when prose are not
        // summary metadata. Show bounded statuses for every visible slot.
        let non_done = view_state
            .tasks
            .iter()
            .filter(|task| task.status != "done")
            .collect::<Vec<_>>();
        for task in non_done.iter().take(FOCUS_MAX_TASK_ROWS) {
            lines.push(format!(
                "  {}",
                focus_text(&task.status, FOCUS_TEXT_MAX_CHARS / 2)
            ));
        }
        let omitted = non_done.len().saturating_sub(FOCUS_MAX_TASK_ROWS);
        if omitted > 0 {
            lines.push(format!("  +{omitted} more non-done"));
        }
    }

    if let Some(review) = &view_state.review {
        lines.push(format!(
            "REVIEW {}",
            focus_text(&review.verdict, FOCUS_TEXT_MAX_CHARS / 2)
        ));
    }

    if view_state.usage_in.is_some()
        || view_state.usage_out.is_some()
        || view_state.usage_requests.is_some()
    {
        lines.push(format!(
            "USAGE in:{} out:{} req:{}",
            view_state
                .usage_in
                .map_or_else(|| "?".to_owned(), |value| value.to_string()),
            view_state
                .usage_out
                .map_or_else(|| "?".to_owned(), |value| value.to_string()),
            view_state
                .usage_requests
                .map_or_else(|| "?".to_owned(), |value| value.to_string()),
        ));
    }

    // Speech is the deliberate latest transcript window and lowest priority.
    // Keep the first request and latest answer explicit so focus mode remains
    // useful even when the transcript tail has scrolled past either one.
    let first_user = view_state.entries.iter().enumerate().find(|(_, entry)| {
        matches!(
            entry.kind,
            crate::state::EntryKind::Speech { is_user: true }
        )
    });
    let latest_assistant = view_state
        .entries
        .iter()
        .enumerate()
        .rev()
        .find(|(_, entry)| {
            matches!(
                entry.kind,
                crate::state::EntryKind::Speech { is_user: false }
            )
        });

    let request_text_limit = FOCUS_TEXT_MAX_CHARS.saturating_sub("REQUEST ".len());
    let answer_text_limit = FOCUS_TEXT_MAX_CHARS.saturating_sub("LATEST ANSWER ".len());
    lines.push(format!(
        "REQUEST {}",
        first_user.map_or_else(
            || "unavailable".into(),
            |(_, entry)| { focus_text(&entry.raw_text, request_text_limit) }
        )
    ));
    lines.push(format!(
        "LATEST ANSWER {}",
        latest_assistant.map_or_else(
            || "unavailable".into(),
            |(_, entry)| { focus_text(&entry.raw_text, answer_text_limit) }
        )
    ));

    let transcript = view_state
        .entries
        .iter()
        .enumerate()
        .rev()
        .filter(|(index, entry)| {
            matches!(entry.kind, crate::state::EntryKind::Speech { .. })
                && Some(*index) != first_user.map(|(index, _)| index)
                && Some(*index) != latest_assistant.map(|(index, _)| index)
        })
        .map(|(_, entry)| focus_text(&entry.raw_text, FOCUS_TEXT_MAX_CHARS))
        .take(FOCUS_MAX_TRANSCRIPT_LINES)
        .collect::<Vec<_>>();
    if !transcript.is_empty() {
        lines.push("LATEST TRANSCRIPT".into());
        lines.extend(transcript.into_iter().rev().map(|line| format!("  {line}")));
    }
    lines.truncate(FOCUS_MAX_SURFACE_LINES);
    lines
}

pub struct TerminalRenderer {
    front_buffer: Vec<Vec<CellState>>,
    back_buffer: Vec<Vec<CellState>>,
    width: u16,
    height: u16,
    invalidated: bool,
    last_cursor_position: Option<(u16, u16)>,
    last_cursor_visible: Option<bool>,
    /// DEC 2026 synchronized-output wrapping (M3 Expressive rank 3). Set once
    /// from motion policy AND terminal capability; when true every CHANGED
    /// frame is wrapped in BSU/ESU and flushed as one atomic burst. The
    /// diff-quiet invariant still holds: an unchanged frame emits zero bytes
    /// (no BSU/ESU either).
    sync_output: bool,
    /// Bytes emitted by the last rendered frame (0 when diff-quiet). The
    /// adaptive frame clock's bytes-per-frame budget reads this.
    last_frame_bytes: u64,
    /// Presentation-only gate scrim blend strength (0..=35). The app drives
    /// this from an effects spring; the default 35 is the static full scrim,
    /// so callers that never animate keep the exact legacy bytes.
    scrim_strength: u16,
    /// M3 Expressive rank 6: theme-load Oklab LUTs. The scrim samples these
    /// instead of mixing per frame over the transcript; an empty store keeps
    /// the legacy tone_mix path (test renderers that never set LUTs).
    color_luts: crate::color_anim::ColorLuts,
    /// M3 Expressive rank 5: presentation-only per-frame row animation
    /// overrides (selection crossfade, hover/press state layers). Empty =
    /// static paint; the app computes it from springs + LUTs.
    row_motion: crate::color_anim::RowMotion,
    /// M3 Expressive rank 7: presentation-only TURN-lane wait facts (running
    /// tool count, spinner liveness, client-observed elapsed/stalled). The
    /// default carries no time-dependent values, so callers that never set
    /// facts keep the exact legacy bytes.
    wait_facts: crate::wait::WaitFacts,
    /// M3 Expressive rank 8: presentation-only gate hero facts (slide offset,
    /// cell-native press, static button emphasis, ask focus fill, resolution
    /// ghost). Default = the legacy static paint, so deterministic mode and
    /// tests that never set facts stay byte-identical.
    gate_presentation: crate::gate_modal::GatePresentation,
    /// The resolution ghost (`None` = no ghost). The app owns the hold timer.
    gate_exit: Option<crate::gate_modal::GateExit>,
    /// M3 Expressive rank 9: presentation-only turn-completion toast (the
    /// transient hero band above the composer). `None` = no toast; the daemon notice
    /// paints as usual. The app owns the dwell/dismiss timing and the springs.
    turn_toast: Option<TurnToastPaint>,
    /// Reusable ANSI emission scratch buffer, eliminating per-frame BufWriter
    /// heap allocation and guaranteeing one atomic write to stdout per frame.
    frame_buf: Vec<u8>,
}

/// M3 Expressive rank 9 (signature moment #2): the transient turn-completion
/// toast painted above the composer, overriding the daemon notice while active. It is
/// presentation-only chrome metadata (the daemon stop reason), never model
/// output. `blend` is the pop-in spring value (0 = chrome rung, 1 = settled
/// inverse band). The stop reason remains available in the Inspector after the
/// toast dismisses.
#[derive(Debug, Clone)]
pub(crate) struct TurnToastPaint {
    pub(crate) outcome: crate::tool_grouping::Outcome,
    pub(crate) reason: String,
    /// Whether the action hint ('Ctrl-End latest') paints — only when there is
    /// real pending new content (a real action, never invented).
    pub(crate) new_content: bool,
    pub(crate) blend: f64,
}

pub struct Frame<'a> {
    pub view_state: &'a ViewState,
    pub theme: &'a Theme,
    pub capability: &'a CapabilityProfile,
    pub input_buffer: &'a ComposerDraft,
    pub connection_label: &'a str,
    pub notice: Option<&'a str>,
    pub cols: u16,
    pub rows: u16,
    pub cursor_visible: bool,
}

impl TerminalRenderer {
    pub fn new(width: u16, height: u16) -> Self {
        let blank_row = vec![CellState::default(); width as usize];
        Self {
            front_buffer: vec![blank_row.clone(); height as usize],
            back_buffer: vec![blank_row; height as usize],
            width,
            height,
            // The terminal may still contain picker or shell cells. A blank
            // front buffer is not evidence that those physical cells are blank.
            invalidated: true,
            last_cursor_position: None,
            last_cursor_visible: None,
            sync_output: false,
            last_frame_bytes: 0,
            scrim_strength: FULL_SCRIM,
            color_luts: crate::color_anim::ColorLuts::default(),
            row_motion: crate::color_anim::RowMotion::default(),
            wait_facts: crate::wait::WaitFacts::default(),
            gate_presentation: crate::gate_modal::GatePresentation::default(),
            gate_exit: None,
            turn_toast: None,
            frame_buf: Vec::with_capacity(16 * 1024),
        }
    }

    /// Install the theme-load Oklab LUT store (rank 6). Rebuilt and re-set on
    /// theme reload; the scrim samples it instead of per-frame tone_mix.
    pub(crate) fn set_color_luts(&mut self, luts: crate::color_anim::ColorLuts) {
        self.color_luts = luts;
    }

    /// Install this frame's presentation-only row animation overrides
    /// (rank 5). The app snapshots them from the spring registry; an empty
    /// motion paints every surface statically.
    pub(crate) fn set_row_motion(&mut self, motion: crate::color_anim::RowMotion) {
        self.row_motion = motion;
    }

    /// Install this frame's presentation-only TURN-lane wait facts (rank 7).
    /// The app derives them from the wait tracker + motion policy; the default
    /// (no facts, frozen spinner) keeps the exact legacy deterministic bytes.
    pub(crate) fn set_wait_facts(&mut self, facts: crate::wait::WaitFacts) {
        self.wait_facts = facts;
    }

    /// Install this frame's presentation-only gate hero facts (rank 8). The
    /// default (zero offset, no press, static roles) paints the exact legacy
    /// bytes, so deterministic captures are unchanged.
    pub(crate) fn set_gate_presentation(
        &mut self,
        presentation: crate::gate_modal::GatePresentation,
    ) {
        self.gate_presentation = presentation;
    }

    /// Install (or clear) the rank-8 resolution ghost. The app owns the hold
    /// timer and clears this; the renderer only paints what it is given.
    pub(crate) fn set_gate_exit(&mut self, exit: Option<crate::gate_modal::GateExit>) {
        self.gate_exit = exit;
    }

    /// Install (or clear) the rank-9 turn-completion toast. The app owns the
    /// dwell/dismiss timing and the pop-in spring; the renderer only paints
    /// what it is given. `None` keeps the legacy daemon-notice band.
    pub(crate) fn set_turn_toast(&mut self, toast: Option<TurnToastPaint>) {
        self.turn_toast = toast;
    }

    /// M3 Expressive rank 9: paint the transient turn-completion hero band
    /// docked directly above the composer (exact composer `x` and `width`,
    /// with matching left accent rail). The fill+ink pop-in eases over the
    /// rank-6 Oklab LUTs (chrome rung -> inverse band, body ink -> stepped
    /// inverse voice); a missing LUT (empty store or failed validation) paints
    /// the static inverse pair, so the palette is never refused. Glyph+word
    /// always carries the outcome, so monochrome survives.
    fn paint_turn_toast(
        band: &mut [CellState],
        color_luts: &crate::color_anim::ColorLuts,
        toast: &TurnToastPaint,
        theme: &Theme,
        capability: &CapabilityProfile,
    ) {
        let voice = toast.outcome.inverse_voice(theme);
        let bg = color_luts
            .toast_bg()
            .map(|lut| lut.sample(toast.blend))
            .unwrap_or(theme.inverse_surface);
        let fg = color_luts
            .toast_fg(voice)
            .map(|lut| lut.sample(toast.blend))
            .unwrap_or(voice);
        let band_style = CellStyle {
            fg,
            bg,
            ..CellStyle::default()
        };
        band.fill(CellState::blank(band_style));
        band[0] = surface_left_rail(capability.glyph, band_style);
        // The daemon reason is chrome metadata: control bytes never paint and
        // the length stays bounded. Marty UX wave D4: the word comes from the
        // ONE shared badge builder (`chrome::stop_badge_word`) so the toast and
        // the Info tab can never disagree about the glyph or the reason bytes.
        let word_style = CellStyle {
            fg,
            bg,
            bold: true,
            ..CellStyle::default()
        };
        let mut runs: Vec<(String, CellStyle)> = vec![(
            format!(
                " {}",
                crate::chrome::stop_badge_word(&toast.reason, capability.glyph)
            ),
            word_style,
        )];
        if toast.new_content {
            // The action hint wears inverse_primary (actionable text on the
            // inverse band) and only appears when there is REAL pending new
            // content — a real action, never invented.
            let hint_style = CellStyle {
                fg: theme.inverse_primary,
                bg,
                bold: true,
                ..CellStyle::default()
            };
            runs.push(("  Ctrl-End latest".to_owned(), hint_style));
        }
        let content = &mut band[1..];
        let mut x = 0usize;
        for (text, style) in runs {
            if x >= content.len() {
                break;
            }
            let layout = layout_text([(text.as_str(), style)], content.len() - x, false, None);
            let painted = layout.rows[0].len().min(content.len() - x);
            paint_row(content, x, &layout.rows[0][..painted]);
            x += painted;
        }
    }

    fn paint_notice_band(
        &mut self,
        view: &ViewState,
        notice: Option<&str>,
        composer_panel: crate::surface::Rect,
        theme: &Theme,
        capability: &CapabilityProfile,
    ) {
        // A single row docked directly above the composer owns notices/errors/toasts,
        // constrained to the exact horizontal bounds of the composer panel.
        // A gate's key feedback wins; ordinary notices and completion toasts
        // stay suppressed during the decision.
        let Some(notice_y) = composer_panel.y.checked_sub(crate::state::NOTICE_ROWS) else {
            return;
        };
        let Some(band) = self
            .back_buffer
            .get_mut(notice_y)
            .and_then(|row| row.get_mut(composer_panel.x..composer_panel.right()))
            .filter(|band| !band.is_empty())
        else {
            return;
        };
        let gate_notice = view.gate_modal.as_ref().and_then(|gate| gate.notice);
        if let Some(error) = view
            .latest_error
            .as_deref()
            .filter(|_| gate_notice.is_none())
        {
            let style = CellStyle {
                fg: theme.on_error_container,
                bg: theme.error_container,
                ..CellStyle::default()
            };
            band.fill(CellState::blank(style));
            band[0] = surface_left_rail(capability.glyph, style);
            // Keep the actionable cause (the tail) and the real recovery command.
            let prefix = " ! ERROR  ";
            let sep = if capability.glyph == GlyphTier::Ascii {
                " / "
            } else {
                " · "
            };
            let hint = if band.len() < 40 {
                "/info"
            } else {
                "see /info"
            };
            let content = &mut band[1..];
            let available = content
                .len()
                .saturating_sub(prefix.len() + hint.len() + sep.width());
            let body = crate::chrome::ellipsize_tail_glyph(error, available, capability.glyph);
            let text = format!("{prefix}{body}{sep}{hint}");
            let layout = layout_text([(text.as_str(), style)], content.len(), false, None);
            paint_row(content, 0, &layout.rows[0]);
        } else if let Some(toast) = self
            .turn_toast
            .as_ref()
            .filter(|_| view.gate_modal.is_none())
        {
            Self::paint_turn_toast(band, &self.color_luts, toast, theme, capability);
        } else if let Some(notice) = if view.gate_modal.is_some() {
            gate_notice
        } else {
            notice
        } {
            let runs = crate::chrome::notice_runs(notice, theme, capability.glyph, band.len() - 1);
            let Some(label) = runs.first() else { return };
            band.fill(CellState::blank(CellStyle {
                fg: theme.on_surface,
                bg: label.style.bg,
                ..CellStyle::default()
            }));
            band[0] = surface_left_rail(
                capability.glyph,
                CellStyle {
                    bold: false,
                    ..label.style
                },
            );
            let content = &mut band[1..];
            let mut x = 0;
            for run in runs {
                if x >= content.len() {
                    break;
                }
                let layout = layout_text(
                    [(run.text.as_str(), run.style)],
                    content.len() - x,
                    false,
                    None,
                );
                let painted = layout.rows[0].len().min(content.len() - x);
                paint_row(content, x, &layout.rows[0][..painted]);
                x += painted;
            }
        } else if let Some(owner) = view.owner.as_deref() {
            let width = owner.width();
            if width > 0 && width <= band.len() {
                let style = CellStyle {
                    fg: theme.on_surface_variant,
                    ..CellStyle::default()
                };
                let layout = layout_text([(owner, style)], width, false, None);
                let x = band.len().saturating_sub(width);
                paint_row(band, x, &layout.rows[0]);
            }
        }
    }

    /// Enable DEC 2026 synchronized-output wrapping (rank 3). The caller ANDs
    /// the motion policy gate with terminal capability detection; the
    /// renderer only knows whether wrapping is permitted at all.
    pub fn set_synchronized_output(&mut self, enabled: bool) {
        self.sync_output = enabled;
    }

    /// Bytes emitted by the last rendered frame; 0 when the diff-quiet
    /// invariant held (quantized output unchanged).
    pub fn last_frame_bytes(&self) -> u64 {
        self.last_frame_bytes
    }

    /// Set the presentation-only gate scrim blend strength (0..=35). Driven
    /// by the app's effects spring; values above 35 clamp to the full scrim.
    pub fn set_scrim_strength(&mut self, strength: u16) {
        self.scrim_strength = strength.min(FULL_SCRIM);
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        let blank_row = vec![CellState::default(); width as usize];
        self.front_buffer = vec![blank_row.clone(); height as usize];
        self.back_buffer = vec![blank_row; height as usize];
        self.invalidated = true;
        self.last_cursor_position = None;
        self.last_cursor_visible = None;
    }

    /// Whether the transcript scrollbar is painted right now.
    ///
    /// This is the single source of truth shared by the painter and the app's
    /// pointer router. A gate-exit ghost (`gate_exit_active`) is a live modal
    /// to the pointer even though it is not one to `ViewState`: the renderer
    /// hides the scrollbar during the non-interactive exit animation, so the
    /// pointer must be hidden there too — a click on the ghosted scrollbar
    /// column must never page the transcript or grab a thumb that is not
    /// painted.
    pub fn scrollbar_painted(
        view_state: &ViewState,
        cols: u16,
        rows: u16,
        gate_exit_active: bool,
    ) -> bool {
        let overlay_open = view_state.modal_open() || gate_exit_active;
        crate::scrollbar::scrollbar_visible_with(view_state, cols, rows, overlay_open)
    }

    pub fn render(&mut self, stdout: &mut io::Stdout, frame: Frame<'_>) -> io::Result<()> {
        self.render_with_writer(stdout, frame)
    }

    /// Render to an arbitrary writer. Kept public for deterministic offline
    /// performance measurement; production callers should use [`Self::render`].
    #[doc(hidden)]
    pub fn render_to_writer<W: Write>(
        &mut self,
        stdout: &mut W,
        frame: Frame<'_>,
    ) -> io::Result<()> {
        self.render_with_writer(stdout, frame)
    }

    fn render_with_writer<W: Write>(&mut self, stdout: &mut W, frame: Frame<'_>) -> io::Result<()> {
        let Frame {
            view_state,
            theme,
            capability,
            input_buffer,
            connection_label,
            notice,
            cols,
            rows,
            cursor_visible,
        } = frame;
        if cols != self.width || rows != self.height {
            self.resize(cols, rows);
        }
        let resized = self.invalidated;
        for row in &mut self.back_buffer {
            row.fill(CellState::default());
        }

        // Density band and dock geometry come from the live frame size every
        // render (spec §3.5): a resize moves every surface together, and no
        // frozen startup profile can pin a stale breakpoint.
        let band = crate::capability::LayoutBand::live(cols, rows);
        let tiny = matches!(band, crate::capability::LayoutBand::Recovery);
        // Share ViewState's row budget, but anchor it to the physical frame:
        // a caller may paint a resize before its wrapped projection catches up.
        let composer = ComposerGeometry::for_size(cols, rows);
        let dock_y = composer.panel.y;
        let status_row = usize::from(rows).saturating_sub(crate::state::STATUS_ROWS);
        let field_top = view_state.field_top();
        let field_end = crate::state::field_end_for_height(usize::from(rows));
        let viewport_height = view_state
            .viewport_height
            .min(field_end.saturating_sub(field_top));
        let (dock_x, dock_width) = (composer.panel.x, composer.panel.w);
        let draft_x = composer.text.x;
        let panel_end = composer.panel.bottom();
        let mut cursor_position = (0, 0);
        let mut caret_in_frame = true;
        if tiny {
            // Tiny recovery screen (spec §6.13): centered facts with the
            // title and quit key in the strongest sanctioned ink.
            let title = CellStyle {
                fg: theme.bright,
                bold: true,
                ..CellStyle::default()
            };
            let muted_style = CellStyle {
                fg: theme.on_surface_variant,
                ..CellStyle::default()
            };
            let paint_centered = |row: &mut Vec<CellState>, text: &str, style: CellStyle| {
                // Center when the text fits; below that, truncate from the
                // left edge like every other bounded surface (1-col terminals
                // must not panic on an 18-cell fact).
                let text_width = text.width();
                let (x, width) = if text_width < row.len() {
                    ((row.len() - text_width) / 2, text_width)
                } else {
                    (0, row.len())
                };
                let layout = layout_text([(text, style)], width.max(1), false, None);
                let painted = layout.rows[0].len().min(row.len() - x);
                paint_row(row, x, &layout.rows[0][..painted]);
            };
            for (y, text) in ["terminal too small", "resize to continue"]
                .into_iter()
                .enumerate()
            {
                if let Some(row) = self.back_buffer.get_mut(y) {
                    let style = if y == 0 { title } else { muted_style };
                    paint_centered(row, text, style);
                }
            }
            if let Some(row) = self.back_buffer.get_mut(2) {
                let layout = layout_text([("q", title), (" quit", muted_style)], 6, false, None);
                let x = row.len().saturating_sub(6) / 2;
                let painted = layout.rows[0].len().min(row.len() - x);
                paint_row(row, x, &layout.rows[0][..painted]);
            }
            // A pending approval still paints its keys-first band at any size
            // it can host a row (§6.13): the island degrades to the fallback
            // band rather than capturing keys invisibly.
            if let Some(modal) = view_state.gate_modal.as_ref() {
                if rows >= 5 {
                    let mut surface =
                        Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                    crate::gate_modal::paint_gate_presented(
                        &mut surface,
                        modal,
                        theme,
                        &self.gate_presentation,
                    );
                }
            } else if let Some(exit) = self.gate_exit.as_ref() {
                // Rank 8 (8b): the resolution ghost survives the modal drop
                // for ~350ms. It only paints on a terminal tall enough for
                // an island; below that the fallback band is skipped too
                // (motion never invents a surface the layout cannot host).
                if rows >= 5 {
                    let voice = self
                        .color_luts
                        .gate_voice(exit_rail_from(exit, theme), exit.outcome.tone(theme));
                    let mut surface =
                        Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                    crate::gate_modal::paint_gate_exit(
                        &mut surface,
                        exit,
                        theme,
                        capability,
                        voice,
                    );
                }
            }
        } else {
            // Rank 8 (8b): the ghost keeps the scrim up while it paints, so
            // the exit reads as one continuous dim rather than a flash of
            // full-brightness transcript behind the island. The app's scrim
            // spring still eases to 0 concurrently (this is the target only).
            let modal_open = view_state.modal_open() || self.gate_exit.is_some();
            // `scrollbar_painted` is the ONE predicate shared with the app's
            // pointer router, so a hidden scrollbar is never clickable.
            let scrollbar =
                Self::scrollbar_painted(view_state, cols, rows, self.gate_exit.is_some());
            let transcript_width = cols as usize - usize::from(scrollbar);
            if view_state.help.is_some() || view_state.settings.is_some() {
                // The help island paints over the field as a modal surface; the
                // field rows beneath it get a neutral fill so nothing bleeds
                // through the transparent transcript area outside the island.
                let field_style = CellStyle {
                    fg: theme.on_surface,
                    bg: Color::Reset,
                    ..CellStyle::default()
                };
                for row in &mut self.back_buffer[field_top..field_end] {
                    row.fill(CellState::blank(field_style));
                }
            } else if view_state.focus_mode {
                let focus_style = CellStyle {
                    fg: theme.on_surface,
                    bg: theme.surface_container_lowest,
                    ..CellStyle::default()
                };
                let focus = focus_lines(view_state, capability);
                for (current_y, text) in (field_top..field_end).zip(focus.iter()) {
                    let row = &mut self.back_buffer[current_y];
                    row.fill(CellState::blank(focus_style));
                    let layout = layout_text(
                        [(text.as_str(), focus_style)],
                        transcript_width,
                        false,
                        None,
                    );
                    paint_row(row, 0, &layout.rows[0]);
                }
            } else {
                let start_idx = view_state.scroll_offset;
                let end_idx = view_state
                    .wrapped_lines
                    .len()
                    .min(start_idx.saturating_add(viewport_height));
                // Modal scrim (spec §3.3): owned fills blend ~35% toward the
                // theme's darkest neutral while a modal is open. Rank 6: the
                // blend samples a precomputed Oklab LUT (no per-frame
                // tone_mix over the transcript); the LUT endpoint IS the
                // legacy static full scrim, so settled and deterministic
                // frames stay byte-identical. Unpainted (Reset) rows stay
                // Reset — the TUI never paints the field base it does not
                // own (§3.2). A fill without a LUT (never a painted role)
                // keeps the legacy mix.
                let scrim_target = modal_open.then_some(theme.surface_container_lowest);
                let scrim_strength = self.scrim_strength;
                let luts = &self.color_luts;
                let scrim = |bg: Color| {
                    let Some(target) = scrim_target else {
                        return bg;
                    };
                    let t = f64::from(scrim_strength) / f64::from(FULL_SCRIM);
                    luts.scrim(bg)
                        .map(|lut| lut.sample(t))
                        .unwrap_or_else(|| crate::diff_view::tone_mix(target, bg, scrim_strength))
                };
                for (current_y, idx) in (field_top..field_end).zip(start_idx..end_idx) {
                    let line = &view_state.wrapped_lines[idx];
                    let bg = scrim(line.bg.unwrap_or(Color::Reset));
                    let row = &mut self.back_buffer[current_y];
                    row.fill(CellState::blank(CellStyle {
                        bg,
                        ..CellStyle::default()
                    }));
                    let marker = view_state.line_markers.get(idx).copied().flatten();
                    let rail = view_state.line_rails.get(idx).copied().unwrap_or(false);
                    let rail_ink = view_state.line_rail_inks.get(idx).copied().flatten();
                    // The vertical rail is pinned to column 0 on EVERY row
                    // kind (assistant speech, user speech, tool card,
                    // notice, gate, compact, and the blank spacer rows), so
                    // the spine never moves and content always starts at
                    // LEDGER_GUTTER. A row's kind/status glyph rides at the
                    // START OF THE HEADER, one cell AFTER the rail (`▐> read`,
                    // `▐! attention`); it is never painted to the rail's left.
                    // The kind slot must measure one cell, so a marker that
                    // would be wide (never emitted by the reducer) degrades to
                    // the blank slot instead of shifting the header.
                    let kind_glyph = marker
                        .filter(|glyph| unicode_width::UnicodeWidthChar::width(*glyph) == Some(1))
                        .unwrap_or(' ');
                    let mut prefix_buf = [0u8; 5];
                    let glyph_len = kind_glyph.encode_utf8(&mut prefix_buf).len();
                    prefix_buf[glyph_len] = b' ';
                    let prefix = std::str::from_utf8(&prefix_buf[..glyph_len + 1]).unwrap_or("  ");
                    let prefix_style = CellStyle {
                        // Marked rows (user lane, activity, gate) keep their
                        // lane/outcome ink; unmarked rows (assistant speech
                        // and spacers) paint a quiet structural spine so the
                        // rail column is identical without borrowing a lane's
                        // ownership voice.
                        fg: if rail || marker.is_some() {
                            rail_ink.unwrap_or(theme.primary)
                        } else {
                            theme.outline_variant
                        },
                        bg,
                        ..CellStyle::default()
                    };
                    row[0] = surface_left_rail(capability.glyph, prefix_style);
                    let max_cols = transcript_width.saturating_sub(1);
                    if max_cols > 0 {
                        let ascii_fast = is_printable_ascii(prefix)
                            && line.spans.iter().all(|span| is_printable_ascii(&span.text));
                        if ascii_fast {
                            let dest = &mut row[1..1 + max_cols];
                            let mut col = 0;
                            for &byte in prefix.as_bytes() {
                                if col >= max_cols {
                                    break;
                                }
                                dest[col] = CellState {
                                    content: CellContent::Grapheme(GraphemeText::ascii(byte)),
                                    style: prefix_style,
                                };
                                col += 1;
                            }
                            for span in &line.spans {
                                if col >= max_cols {
                                    break;
                                }
                                let style = CellStyle {
                                    fg: span.fg,
                                    bg: span.bg.map(scrim).unwrap_or(bg),
                                    bold: span.bold,
                                    italic: span.italic,
                                    underline: span.underline,
                                    strike: span.strike,
                                };
                                for &byte in span.text.as_bytes() {
                                    if col >= max_cols {
                                        break;
                                    }
                                    dest[col] = CellState {
                                        content: CellContent::Grapheme(GraphemeText::ascii(byte)),
                                        style,
                                    };
                                    col += 1;
                                }
                            }
                        } else {
                            let runs = std::iter::once((prefix, prefix_style)).chain(
                                line.spans.iter().map(|span| {
                                    (
                                        span.text.as_str(),
                                        CellStyle {
                                            fg: span.fg,
                                            bg: span.bg.map(scrim).unwrap_or(bg),
                                            bold: span.bold,
                                            italic: span.italic,
                                            underline: span.underline,
                                            strike: span.strike,
                                        },
                                    )
                                }),
                            );
                            let layout = layout_text(runs, max_cols, false, None);
                            paint_row(row, 1, &layout.rows[0]);
                        }
                    }
                }
            }

            let help_active = view_state.help.is_some() || view_state.settings.is_some();
            // While a modal owns the screen the composer is suspended:
            // the draft must not be visible and the caret must not move.
            if !help_active {
                // Spec §6.9 (D1): the dock fills on the panel rung —
                // `surface_container_high` in every theme. The element rung
                // stays reserved for the gates and the session switcher.
                let dock_style = CellStyle {
                    bg: theme.surface_container_high,
                    ..CellStyle::default()
                };
                let rail = surface_left_rail(
                    capability.glyph,
                    CellStyle {
                        fg: theme.primary,
                        ..dock_style
                    },
                );
                for row in &mut self.back_buffer[dock_y..panel_end] {
                    row[dock_x + 1..dock_x + dock_width].fill(CellState::blank(dock_style));
                    row[dock_x] = rail.clone();
                }
                // End the surface and its accent together halfway through
                // the spacer row. Its lower half stays on the terminal background.
                if panel_end < status_row
                    && capability.glyph == GlyphTier::UnicodeSafe
                    && capability.color != ColorTier::Monochrome
                    && dock_style.bg != Color::Reset
                {
                    let edge = &mut self.back_buffer[panel_end][dock_x..dock_x + dock_width];
                    edge[0] = CellState {
                        content: CellContent::Grapheme("▝".into()),
                        style: CellStyle {
                            fg: theme.primary,
                            ..CellStyle::default()
                        },
                    };
                    edge[1..].fill(CellState {
                        content: CellContent::Grapheme("▀".into()),
                        style: CellStyle {
                            fg: dock_style.bg,
                            ..CellStyle::default()
                        },
                    });
                }
                // An empty draft stays cleanly blank (no placeholder text).
                let draft_style = CellStyle {
                    fg: theme.bright,
                    bg: theme.surface_container_high,
                    bold: true,
                    ..CellStyle::default()
                };
                let content_width = composer.text.w;
                let draft_layout = layout_text(
                    [(input_buffer.as_str(), draft_style)],
                    content_width,
                    true,
                    Some(input_buffer.cursor()),
                );
                let visible = input_buffer.visible_rows(
                    content_width,
                    draft_layout.rows.len(),
                    draft_layout.cursor.1,
                );
                for (visible_row, row) in visible.clone().enumerate() {
                    let Some(cells) = draft_layout.rows.get(row) else {
                        break;
                    };
                    paint_row(
                        &mut self.back_buffer[composer.text.y + visible_row],
                        draft_x,
                        cells,
                    );
                }
                // Keep model and confirmed policy facts visible even as the
                // draft wraps. This row never changes the editor's geometry.
                paint_composer_footer(
                    &mut self.back_buffer[panel_end - 1][draft_x..draft_x + content_width],
                    view_state,
                    theme,
                    capability.glyph,
                );
                caret_in_frame = visible.contains(&draft_layout.cursor.1);
                if caret_in_frame {
                    cursor_position = (
                        (draft_x + draft_layout.cursor.0) as u16,
                        (composer.text.y + draft_layout.cursor.1 - visible.start) as u16,
                    );
                }
            }

            // Marty UX wave D4 + user polish: the slim status lane owns the
            // LAST row, BELOW the composer dock, and paints TEXT ONLY on the
            // terminal background (no `surface_container_lowest` fill and no
            // `└`/`┘` corner glyphs). The help hint owns the far right end of
            // this row; the fact budget excludes the hint plus one separator
            // cell so facts never collide with it.
            let hint = crate::keys::key_hint(cols as usize, crate::keys::enhanced());
            let expanded;
            let hint = if view_state.connection_name == "Using ChatGPT plan" && cols >= 46 {
                "Using ChatGPT plan"
            } else if crate::settings::Settings::show_shortcut(
                cols,
                view_state.pending_new_content > 0 || view_state.provider_retry.is_some(),
            ) {
                expanded = format!("F2 settings   {hint}");
                &expanded
            } else {
                hint
            };
            let hint_runs = crate::chrome::key_hint_runs(hint, theme);
            let hint_width = hint_runs.iter().map(|run| run.text.width()).sum::<usize>();
            let hint_visible = hint_width > 0 && hint_width < cols as usize;
            let hint_reserved = if hint_visible { hint_width + 1 } else { 0 };
            let facts_width = (cols as usize).saturating_sub(hint_reserved);
            let status_runs = crate::chrome::slim_status_runs(
                view_state,
                connection_label,
                theme,
                capability.glyph,
                view_state.spinner_phase,
                band,
                facts_width,
                &self.wait_facts,
            );
            let row = &mut self.back_buffer[status_row];
            // The frame clear already reset this row to the terminal
            // background (`Color::Reset`), so no tonal fill is painted.
            let mut status_x = 0usize;
            for run in status_runs {
                if status_x >= row.len() {
                    break;
                }
                let layout = layout_text(
                    [(run.text.as_str(), run.style)],
                    row.len() - status_x,
                    false,
                    None,
                );
                let painted = layout.rows[0].len().min(row.len() - status_x);
                paint_row(row, status_x, &layout.rows[0][..painted]);
                status_x += painted;
            }
            if hint_visible {
                let mut hint_x = cols as usize - hint_width;
                for run in hint_runs {
                    let layout = layout_text(
                        [(run.text.as_str(), run.style)],
                        hint_width.max(1),
                        false,
                        None,
                    );
                    paint_row(row, hint_x, &layout.rows[0]);
                    hint_x += run.text.width();
                }
            }

            if scrollbar {
                let scrollbar_x = cols as usize - 1;
                let track = crate::scrollbar::painted_track_rows(view_state, rows);
                let geometry = ScrollbarGeometry::with_track_start(
                    view_state.total_lines,
                    track.len(),
                    track.start,
                );
                let thumb_top =
                    geometry.thumb_top(view_state.max_scroll_offset, view_state.scroll_offset);
                for (r, y) in track.enumerate() {
                    // Spec §6.12: track `│` in outline_variant, thumb `▐` in
                    // outline (>= 2.2 vs track).
                    let is_thumb = r >= thumb_top && r < thumb_top + geometry.thumb_height;
                    // Rank 5: while the thumb is dragged it rides the 16%
                    // drag state layer on an effects spring (presentation
                    // only; deterministic mode snaps to the endpoint).
                    let thumb_ink = if self.row_motion.scrollbar_drag > 0.0 {
                        self.color_luts
                            .drag()
                            .map(|lut| lut.sample(self.row_motion.scrollbar_drag))
                            .unwrap_or(theme.outline)
                    } else {
                        theme.outline
                    };
                    let (ch, fg) = if is_thumb {
                        (structural_glyph(capability.glyph, '▐', '#'), thumb_ink)
                    } else {
                        (
                            structural_glyph(capability.glyph, '│', '|'),
                            theme.outline_variant,
                        )
                    };
                    self.back_buffer[y][scrollbar_x] = CellState {
                        content: CellContent::Grapheme(ch.into()),
                        style: CellStyle {
                            fg,
                            ..CellStyle::default()
                        },
                    };
                }
            }
        }

        if !tiny {
            self.paint_notice_band(view_state, notice, composer.panel, theme, capability);
        }

        // Modal surfaces composite above the field, lowest first: picker,
        // help or inspector, then the session switcher, palette and gate.
        // They write cells only; the front-buffer diff owns terminal output.
        if !tiny {
            if let Some(picker) = view_state.model_picker.as_ref() {
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                crate::picker::paint_picker(&mut surface, picker, theme, &self.row_motion);
            } else if let Some(settings) = view_state.settings.as_ref() {
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                crate::settings::paint(&mut surface, settings, theme);
            } else if let Some(help) = view_state.help.as_ref() {
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                crate::help_surface::paint_help(
                    &mut surface,
                    &help.rows,
                    &help.query,
                    help.scroll_offset,
                    theme,
                );
            } else if let Some(report) = view_state.report_panel.as_ref() {
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                crate::report::paint_report_panel(&mut surface, report, theme);
            } else if let Some(inspector) = view_state.inspector.as_ref() {
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                let data = crate::inspector::InspectorData {
                    queue: &view_state.queue_items,
                    tasks: &view_state.tasks,
                    working_notes: &view_state.working_notes,
                    review: view_state.review.as_ref(),
                };
                if let Some((x, y)) = crate::inspector::paint_inspector(
                    &mut surface,
                    inspector,
                    data,
                    theme,
                    &self.row_motion,
                ) {
                    cursor_position = (x as u16, y as u16);
                    caret_in_frame = true;
                }
            }
            if let Some(switcher) = view_state.session_switcher.as_ref() {
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                crate::session_switcher::paint_switcher(
                    &mut surface,
                    switcher,
                    theme,
                    &self.row_motion,
                );
            }
            if view_state.settings.is_none()
                && view_state.help.is_none()
                && view_state.report_panel.is_none()
                && view_state.model_picker.is_none()
                && view_state.inspector.is_none()
            {
                if let Some(palette) = view_state.palette.as_ref() {
                    // End above the notice row so a refusal reason stays
                    // visible above the dock.
                    let mut surface =
                        Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                    if let Some(rect) = crate::palette::palette_rect(
                        cols as usize,
                        dock_y.saturating_sub(crate::state::NOTICE_ROWS),
                        dock_x,
                        dock_width,
                        palette.visible_len(),
                    )
                    // The island needs border(2) + at least one list row +
                    // the key hint row; anything shorter would paint a frame
                    // with no command in it, so use the one-row strip.
                    .filter(|rect| rect.h >= 4)
                    {
                        crate::palette::paint_palette(
                            &mut surface,
                            palette,
                            rect,
                            theme,
                            &self.row_motion,
                        );
                    } else {
                        // Too short for the island: a one-row strip keeps the
                        // open palette visible instead of nothing.
                        crate::palette::paint_palette_fallback(
                            &mut surface,
                            palette,
                            dock_y.saturating_sub(crate::state::NOTICE_ROWS + 1),
                            theme,
                        );
                    }
                }
            }
            if let Some(modal) = view_state.gate_modal.as_ref() {
                // The daemon is waiting for a human decision: the gate is the
                // top-most surface and owns input until it is resolved.
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                crate::gate_modal::paint_gate_presented(
                    &mut surface,
                    modal,
                    theme,
                    &self.gate_presentation,
                );
            } else if let Some(exit) = self.gate_exit.as_ref() {
                // Rank 8 (8b): the truthful resolution ghost, painted for
                // ~350ms after the modal drops. It carries no chips, no
                // `[y]`, and no `QUESTION`, and captures no keys (the app's
                // gate capture keys off `view_state.gate_modal`).
                let voice = self
                    .color_luts
                    .gate_voice(exit_rail_from(exit, theme), exit.outcome.tone(theme));
                let mut surface =
                    Surface::new(&mut self.back_buffer, cols as usize, capability.glyph);
                crate::gate_modal::paint_gate_exit(&mut surface, exit, theme, capability, voice);
            }
        }

        // An opaque overlay can cover either half of a field grapheme. Its
        // rectangle must not expand into the field, and neither the covered
        // lead nor an orphaned continuation may reach the terminal diff.
        // Repair only the clipped remnants, preserving each surface's style.
        for row in &mut self.back_buffer {
            let mut x = 0;
            while x < row.len() {
                let width = match &row[x].content {
                    CellContent::Grapheme(text) if text.is_single_ascii() => {
                        x += 1;
                        continue;
                    }
                    CellContent::Grapheme(text) => text.width(),
                    CellContent::Continuation => 0,
                };
                if width > 0
                    && x + width <= row.len()
                    && row[x + 1..x + width]
                        .iter()
                        .all(|cell| cell.content == CellContent::Continuation)
                {
                    x += width;
                } else {
                    row[x] = CellState::blank(row[x].style);
                    x += 1;
                }
            }
        }

        let cursor_visible = cursor_visible && caret_in_frame && !tiny;
        // Check a row once. A cursor-only frame has no cell runs to encode,
        // and a small edit should not walk every unchanged grapheme again.
        let mut changed_rows = self
            .front_buffer
            .iter()
            .zip(&self.back_buffer)
            .enumerate()
            .filter(|(_, (front, back))| resized || front != back)
            .peekable();
        let cells_changed = resized || changed_rows.peek().is_some();
        let cursor_position_changed =
            cells_changed || self.last_cursor_position != Some(cursor_position);
        let cursor_visibility_changed = self.last_cursor_visible != Some(cursor_visible);
        if !cells_changed && !cursor_position_changed && !cursor_visibility_changed {
            // Diff-quiet invariant: quantized output unchanged -> ZERO bytes,
            // including no DEC 2026 BSU/ESU wrapper.
            self.last_frame_bytes = 0;
            return Ok(());
        }

        // Rank 3: DEC 2026 synchronized update. BSU opens the atomic frame,
        // ESU closes it; the single flush below ships the whole burst at
        // once, so a supporting terminal presents the frame tear-free.
        // Capability-gated by the caller; unsupported terminals never see
        // these bytes.
        self.frame_buf.clear();
        let writer = &mut self.frame_buf;
        if self.sync_output {
            writer.write_all(SYNC_BSU)?;
        }
        if resized {
            queue!(
                writer,
                SetAttribute(Attribute::Reset),
                ResetColor,
                Clear(ClearType::All)
            )?;
        }
        // Every changed frame ends with ResetColor. L0 needs no explicit 49m
        // until a raised background has actually been emitted in this frame.
        let mut emitted_background = Color::Reset;
        // M3 Expressive rank 4: underline/strike are emitted only when they
        // CHANGE (like the background), not per run. A frame with no links or
        // cancelled intents emits zero extra attribute bytes, keeping the
        // tiny-frame byte bound and adding no streaming latency. Each changed
        // frame starts from a reset rendition (the prior frame ends with
        // Attribute::Reset, and a resize re-resets here), so false is correct.
        let mut emitted_underline = false;
        let mut emitted_strike = false;
        for (y, (front_row, back_row)) in changed_rows {
            let mut x = 0;
            while x < back_row.len() {
                let end = cluster_end(back_row, x);
                if !resized && back_row[x..end] == front_row[x..end] {
                    x = end;
                    continue;
                }
                let style = back_row[x].style;
                let mut run_end = end;
                while run_end < back_row.len() {
                    let next_end = cluster_end(back_row, run_end);
                    if back_row[run_end].style != style
                        || (!resized && back_row[run_end..next_end] == front_row[run_end..next_end])
                    {
                        break;
                    }
                    run_end = next_end;
                }
                queue!(writer, cursor::MoveTo(x as u16, y as u16))?;
                let bg = capability.color(style.bg);
                if bg != emitted_background {
                    queue!(writer, SetBackgroundColor(bg))?;
                    emitted_background = bg;
                }
                queue!(
                    writer,
                    SetForegroundColor(capability.color(style.fg)),
                    SetAttribute(if style.bold {
                        Attribute::Bold
                    } else {
                        Attribute::NormalIntensity
                    }),
                    SetAttribute(if style.italic {
                        Attribute::Italic
                    } else {
                        Attribute::NoItalic
                    })
                )?;
                // M3 Expressive rank 4: real underline (links) and real
                // strikethrough (cancelled intents), emitted only on change so
                // the diff-quiet invariant and the frame byte budget hold — a
                // run whose quantized style is unchanged emits zero bytes.
                if style.underline != emitted_underline {
                    queue!(
                        writer,
                        SetAttribute(if style.underline {
                            Attribute::Underlined
                        } else {
                            Attribute::NoUnderline
                        })
                    )?;
                    emitted_underline = style.underline;
                }
                if style.strike != emitted_strike {
                    queue!(
                        writer,
                        SetAttribute(if style.strike {
                            Attribute::CrossedOut
                        } else {
                            Attribute::NotCrossedOut
                        })
                    )?;
                    emitted_strike = style.strike;
                }
                for cell in &back_row[x..run_end] {
                    if let CellContent::Grapheme(text) = &cell.content {
                        write!(writer, "{text}")?;
                    }
                }
                x = run_end;
            }
        }
        if cursor_position_changed && cols > 0 && rows > 0 {
            queue!(writer, cursor::MoveTo(cursor_position.0, cursor_position.1))?;
        }
        if cursor_visibility_changed {
            if cursor_visible {
                queue!(writer, cursor::Show)?;
            } else {
                queue!(writer, cursor::Hide)?;
            }
        }
        if cells_changed {
            queue!(writer, ResetColor, SetAttribute(Attribute::Reset))?;
        }
        if self.sync_output {
            writer.write_all(SYNC_ESU)?;
        }
        stdout.write_all(&self.frame_buf)?;
        stdout.flush()?;
        self.last_frame_bytes = self.frame_buf.len() as u64;
        // Only a successfully flushed frame becomes the diff baseline.
        std::mem::swap(&mut self.front_buffer, &mut self.back_buffer);
        self.invalidated = false;
        self.last_cursor_position = Some(cursor_position);
        self.last_cursor_visible = Some(cursor_visible);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::TerminalRenderer;
    use crate::state::TaskItem;
    use crate::{
        capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier},
        ComposerDraft, Theme, ViewState,
    };
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    fn test_capability() -> CapabilityProfile {
        CapabilityProfile {
            color: ColorTier::TrueColor,
            glyph: GlyphTier::UnicodeSafe,
            layout: LayoutTier::Regular,
            alternate_screen: true,
        }
    }

    #[test]
    fn ask_ghost_pending_voice_key_matches_the_store_across_tiers() {
        // Rank 8 (8b): the app's Ask ghost rail lookup key, the renderer's
        // `exit_rail_from` key, and the LUT store key are ONE source (raw
        // theme.tertiary), so the Ask rail ease starts on every tier where the
        // pair survives validation. The OLD app key was the capability-quantized
        // chip `tertiary_text`, which diverged on Ansi tiers (and on the 4.5:1
        // fallback) and silently skipped the ease.
        use crate::gate_modal::GateExit;
        let theme = Theme::load();
        let ask_exit = GateExit::new(
            kepik_types::GateKind::Ask,
            "q".into(),
            crate::tool_grouping::Outcome::Ok,
            0,
            1,
        )
        .unwrap();
        let approval_exit = GateExit::new(
            kepik_types::GateKind::Approval,
            "d".into(),
            crate::tool_grouping::Outcome::Ok,
            0,
            1,
        )
        .unwrap();
        for tier in [ColorTier::Ansi16, ColorTier::Ansi256, ColorTier::TrueColor] {
            let cap = CapabilityProfile {
                color: tier,
                glyph: GlyphTier::UnicodeSafe,
                layout: LayoutTier::Regular,
                alternate_screen: true,
            };
            let luts = crate::color_anim::ColorLuts::build(&theme, &cap);
            // The shared source equals the raw store key on every tier.
            assert_eq!(
                GateExit::pending_voice(kepik_types::GateKind::Ask, &theme),
                theme.tertiary,
                "{tier:?}: Ask pending voice must be the raw tertiary store key"
            );
            assert_eq!(
                GateExit::pending_voice(kepik_types::GateKind::Approval, &theme),
                theme.warning,
                "{tier:?}: Approval pending voice must be warning"
            );
            // The renderer's key agrees with the app's shared source.
            assert_eq!(
                super::exit_rail_from(&ask_exit, &theme),
                GateExit::pending_voice(kepik_types::GateKind::Ask, &theme),
                "{tier:?}: renderer/app Ask key disagree"
            );
            assert_eq!(
                super::exit_rail_from(&approval_exit, &theme),
                GateExit::pending_voice(kepik_types::GateKind::Approval, &theme),
                "{tier:?}: renderer/app Approval key disagree"
            );
            // The unified key hits the store exactly where the raw key does.
            for to in [theme.success, theme.warning, theme.error, theme.primary] {
                assert_eq!(
                    luts.gate_voice(
                        GateExit::pending_voice(kepik_types::GateKind::Ask, &theme),
                        to
                    )
                    .is_some(),
                    luts.gate_voice(theme.tertiary, to).is_some(),
                    "{tier:?}: the unified Ask key must hit the store like the raw key"
                );
            }
            // Regression evidence: the OLD quantized chip key diverges from the
            // raw store key on the Ansi tiers (why the old app lookup missed).
            if matches!(tier, ColorTier::Ansi16 | ColorTier::Ansi256) {
                assert_ne!(
                    luts.gate_chips().tertiary_text,
                    theme.tertiary,
                    "{tier:?}: expected the quantized chip key to diverge from the raw store key"
                );
            }
        }
        // On TrueColor at least one Ask pending-voice pair survives, so the ease
        // can actually start (the bug silently skipped it on every tier).
        let luts = crate::color_anim::ColorLuts::build(&theme, &test_capability());
        assert!(
            [theme.success, theme.warning, theme.error, theme.primary]
                .iter()
                .any(|&to| luts.gate_voice(theme.tertiary, to).is_some()),
            "TrueColor: no Ask pending-voice pair survived; the ease could never start"
        );
    }

    fn render_frame(
        renderer: &mut TerminalRenderer,
        view: &ViewState,
        draft: &ComposerDraft,
        connection_label: &str,
    ) -> Vec<u8> {
        let theme = Theme::load();
        let capability = test_capability();
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: draft,
                    connection_label,
                    notice: None,
                    cols: view.terminal_width,
                    rows: view.terminal_height,
                    cursor_visible: true,
                },
            )
            .unwrap();
        output
    }

    fn span(text: &str) -> crate::state::StyledSpan {
        crate::state::StyledSpan {
            text: text.into(),
            fg: Theme::load().on_surface,
            bg: None,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        }
    }

    fn view_with_spans(cols: u16, spans: Vec<crate::state::StyledSpan>) -> ViewState {
        let mut view = ViewState::new(cols, 24);
        view.wrapped_lines = vec![crate::state::RenderLine {
            spans,
            is_user: false,
            bg: None,
        }];
        view.scroll_offset = 0;
        view.total_lines = 1;
        view.line_markers = vec![None];
        view.line_rails = vec![false];
        view.line_rail_inks = vec![None];
        view
    }

    /// A view with one owned-background transcript lane (the user lane) and
    /// an optional pending gate, so the scrim blend has a real Rgb base to
    /// mix (Reset bases are never scrimmed — the TUI does not paint field
    /// base it does not own).
    fn view_with_gate(cols: u16, gate_open: bool) -> ViewState {
        let theme = Theme::load();
        let mut view = ViewState::new(cols, 24);
        view.wrapped_lines = vec![crate::state::RenderLine {
            spans: vec![span("user lane text")],
            is_user: true,
            bg: Some(theme.primary_container),
        }];
        view.scroll_offset = 0;
        view.total_lines = 1;
        view.line_markers = vec![None];
        view.line_rails = vec![false];
        view.line_rail_inks = vec![None];
        if gate_open {
            let gate = kepik_types::PendingGate {
                gate_id: "7".into(),
                session_id: "s".into(),
                kind: kepik_types::GateKind::Approval,
                description: "edit notes.txt".into(),
                call_id: None,
                fingerprint: None,
                preview: None,
                options: vec![],
                multiple: false,
            };
            crate::gate_modal::sync(&mut view.gate_modal, Some(&gate));
        }
        view
    }

    fn transcript_bg(renderer: &TerminalRenderer, view: &ViewState) -> crossterm::style::Color {
        renderer.front_buffer[view.field_top()][1].style.bg
    }

    fn assert_complete_clusters(renderer: &TerminalRenderer) {
        for (y, row) in renderer.front_buffer.iter().enumerate() {
            let mut x = 0;
            while x < row.len() {
                let super::CellContent::Grapheme(text) = &row[x].content else {
                    panic!("orphan continuation at {x},{y}");
                };
                let width = text.width();
                assert!(
                    width > 0 && x + width <= row.len(),
                    "clipped lead at {x},{y}"
                );
                assert!(
                    row[x + 1..x + width]
                        .iter()
                        .all(|cell| { cell.content == super::CellContent::Continuation }),
                    "missing continuation at {x},{y}"
                );
                x += width;
            }
        }
    }

    #[test]
    fn render_lane_overlay_edges_never_split_transcript_clusters() {
        for cols in [40, 80, 200] {
            for shift in ["", "x"] {
                let mut view = view_with_gate(cols, true);
                let line = crate::state::RenderLine {
                    spans: vec![span(&format!("{shift}{}", "界".repeat(cols as usize)))],
                    is_user: false,
                    bg: None,
                };
                view.wrapped_lines = vec![line; view.viewport_height];
                view.total_lines = view.wrapped_lines.len();
                let mut renderer = TerminalRenderer::new(cols, 24);
                let mut screen = AnsiScreen::new(cols as usize, 24);
                let bytes = render_frame(&mut renderer, &view, &ComposerDraft::new(), "daemon");
                assert_complete_clusters(&renderer);
                screen.replay(&bytes);
                screen.assert_matches(&renderer);

                view.gate_modal = None;
                view.open_help("");
                let bytes = render_frame(&mut renderer, &view, &ComposerDraft::new(), "daemon");
                assert_complete_clusters(&renderer);
                screen.replay(&bytes);
                screen.assert_matches(&renderer);
            }
        }
    }

    #[test]
    fn render_lane_dimensions_and_overlay_matrix_stay_bounded() {
        let theme = Theme::load();
        let draft = ComposerDraft::from("界👩\u{200d}💻e\u{301}\nsecond row");
        let mut renderer = TerminalRenderer::new(0, 0);
        for cols in [0, 1, 40, 80, 200] {
            for rows in [0, 1, 5, 7, 8, 24] {
                let mut view = view_with_gate(cols, true);
                view.resize(cols, rows, &theme);
                for overlay in 0..3 {
                    if overlay == 1 {
                        view.gate_modal = None;
                        view.open_help("");
                    } else if overlay == 2 {
                        view.help = None;
                    }
                    let bytes = render_frame(&mut renderer, &view, &draft, "daemon");
                    printed_runs(&bytes, cols as usize, rows as usize);
                    assert_complete_clusters(&renderer);
                    if let Some((x, y)) = renderer.last_cursor_position {
                        if cols > 0 && rows > 0 {
                            assert!(x < cols && y < rows);
                        }
                    }
                    assert!(render_frame(&mut renderer, &view, &draft, "daemon").is_empty());
                }
            }
        }
    }

    #[test]
    fn render_lane_frame_shrink_clips_stale_view_geometry() {
        let theme = Theme::load();
        let mut view = view_with_gate(200, true);
        let draft = ComposerDraft::from("界");
        let mut renderer = TerminalRenderer::new(200, 24);
        for help in [false, true] {
            if help {
                view.gate_modal = None;
                view.open_help("");
            }
            for (cols, rows) in [(40, 8), (80, 10), (200, 8)] {
                let mut bytes = Vec::new();
                renderer
                    .render_to_writer(
                        &mut bytes,
                        super::Frame {
                            view_state: &view,
                            theme: &theme,
                            capability: &test_capability(),
                            input_buffer: &draft,
                            connection_label: "daemon",
                            notice: None,
                            cols,
                            rows,
                            cursor_visible: true,
                        },
                    )
                    .unwrap();
                printed_runs(&bytes, cols as usize, rows as usize);
                assert_complete_clusters(&renderer);
            }
        }
    }

    #[test]
    fn unchanged_frame_emits_zero_bytes() {
        let view = view_with_spans(80, vec![span("hello")]);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let first = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(!first.is_empty());
        assert_eq!(renderer.last_frame_bytes(), first.len() as u64);
        let second = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(second.is_empty(), "diff-quiet violated: {second:?}");
        assert_eq!(renderer.last_frame_bytes(), 0);
    }

    /// Rank 3: with synchronized output enabled, every CHANGED frame is
    /// wrapped in exactly one BSU ... ESU pair (atomic presentation), and an
    /// unchanged frame still emits nothing — no wrapper bytes either.
    #[test]
    fn synchronized_output_wraps_only_changed_frames() {
        let view = view_with_spans(80, vec![span("hello")]);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        renderer.set_synchronized_output(true);
        let first = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(
            first.starts_with(super::SYNC_BSU),
            "frame must open with BSU"
        );
        assert!(
            first.ends_with(super::SYNC_ESU),
            "frame must close with ESU"
        );
        assert_eq!(
            first
                .windows(super::SYNC_BSU.len())
                .filter(|w| *w == super::SYNC_BSU)
                .count(),
            1
        );
        assert_eq!(
            first
                .windows(super::SYNC_ESU.len())
                .filter(|w| *w == super::SYNC_ESU)
                .count(),
            1
        );
        assert_eq!(renderer.last_frame_bytes(), first.len() as u64);
        // Unchanged: zero bytes, no BSU/ESU.
        let second = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(second.is_empty());
        // Changed again (notice appears): wrapped again.
        let theme = Theme::load();
        let capability = test_capability();
        let mut third = Vec::new();
        renderer
            .render_with_writer(
                &mut third,
                super::Frame {
                    view_state: &view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &draft,
                    connection_label: "connected",
                    notice: Some("a notice"),
                    cols: 80,
                    rows: 24,
                    cursor_visible: true,
                },
            )
            .unwrap();
        assert!(third.starts_with(super::SYNC_BSU) && third.ends_with(super::SYNC_ESU));
    }

    /// Rank 3 capability gate: the default renderer (sync output disabled)
    /// never emits DEC 2026 bytes, so unsupported terminals and deterministic
    /// captures see the exact legacy stream.
    #[test]
    fn synchronized_output_disabled_emits_no_mode_bytes() {
        let view = view_with_spans(80, vec![span("hello")]);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let first = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(!first
            .windows(8)
            .any(|w| w == b"\x1b[?2026h" || w == b"\x1b[?2026l"));
        let changed = view_with_spans(80, vec![span("hello again")]);
        let second = render_frame(&mut renderer, &changed, &draft, "connected");
        assert!(!second
            .windows(8)
            .any(|w| w == b"\x1b[?2026h" || w == b"\x1b[?2026l"));
    }

    /// The scrim strength knob is presentation-only: strength 0 with a gate
    /// open paints the transcript exactly as if no gate were open, and the
    /// default (full) scrim matches the legacy static blend.
    #[test]
    fn scrim_strength_zero_matches_no_gate_and_default_is_full() {
        let draft = ComposerDraft::new();
        let open = view_with_gate(100, true);
        let closed = view_with_gate(100, false);
        let mut renderer = TerminalRenderer::new(100, 24);
        renderer.set_scrim_strength(0);
        render_frame(&mut renderer, &open, &draft, "connected");
        let unscrimmed = transcript_bg(&renderer, &open);
        let mut reference = TerminalRenderer::new(100, 24);
        render_frame(&mut reference, &closed, &draft, "connected");
        assert_eq!(unscrimmed, transcript_bg(&reference, &closed));
        // Default renderer = full scrim; strength 35 is identical to it.
        let mut full_default = TerminalRenderer::new(100, 24);
        render_frame(&mut full_default, &open, &draft, "connected");
        let mut full_explicit = TerminalRenderer::new(100, 24);
        full_explicit.set_scrim_strength(35);
        render_frame(&mut full_explicit, &open, &draft, "connected");
        assert_eq!(
            transcript_bg(&full_default, &open),
            transcript_bg(&full_explicit, &open)
        );
        assert_ne!(transcript_bg(&full_default, &open), unscrimmed);
        // Clamping: above-full strengths never over-blend.
        let mut over = TerminalRenderer::new(100, 24);
        over.set_scrim_strength(200);
        render_frame(&mut over, &open, &draft, "connected");
        assert_eq!(
            transcript_bg(&over, &open),
            transcript_bg(&full_default, &open)
        );
    }

    /// The gate scrim fade driven by the rank-2 effects spring: a monotonic
    /// blend from the unscrimmed lane to the full scrim, endpoints exact,
    /// every frame byte-quiet once settled. When KEPIK_M3_CAPTURE_DIR is set,
    /// the raw frames are written there for visual review (opt-in evidence
    /// capture; the assertions run either way).
    #[test]
    fn scrim_spring_fade_is_monotonic_and_settles_byte_quiet() {
        use crate::motion::{MotionPolicy, MotionScheme, SpringRegistry};
        use std::time::{Duration, Instant};

        let policy = MotionPolicy::new(true, false, false);
        let mut springs = SpringRegistry::new(policy);
        let spring = MotionScheme::Expressive.effects_default();
        let start = Instant::now();
        springs.start("gate.scrim", spring, 0.0, 35.0, start);

        let view = view_with_gate(100, true);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(100, 24);
        let capture_dir = std::env::var_os("KEPIK_M3_CAPTURE_DIR");
        if let Some(dir) = &capture_dir {
            std::fs::create_dir_all(dir).expect("capture dir");
        }
        let mut previous: Option<(u8, u8, u8)> = None;
        let mut frames = 0;
        let mut last_bytes = Vec::new();
        // Each channel moves monotonically TOWARD the full-scrim target
        // (the mix is linear in strength); the direction depends on the
        // theme, so derive it from the endpoints instead of assuming.
        let theme = Theme::load();
        let base = theme.primary_container;
        let target = crate::diff_view::tone_mix(theme.surface_container_lowest, base, 35);
        let (
            crossterm::style::Color::Rgb {
                r: br,
                g: bg_,
                b: bb,
            },
            crossterm::style::Color::Rgb {
                r: tr,
                g: tg,
                b: tb,
            },
        ) = (base, target)
        else {
            panic!("theme roles must be Rgb")
        };
        for step in 0..=40 {
            let now = start + Duration::from_millis(step * 16);
            springs.tick(now);
            let strength = springs.value("gate.scrim", now).expect("registered");
            renderer.set_scrim_strength(strength.round() as u16);
            let bytes = render_frame(&mut renderer, &view, &draft, "connected");
            let bg = transcript_bg(&renderer, &view);
            let crossterm::style::Color::Rgb { r, g, b } = bg else {
                panic!("scrimmed lane must stay Rgb: {bg:?}")
            };
            if let Some((pr, pg, pb)) = previous {
                let toward = |now: u8, prev: u8, from: u8, to: u8| {
                    if to <= from {
                        now <= prev
                    } else {
                        now >= prev
                    }
                };
                assert!(
                    toward(r, pr, br, tr) && toward(g, pg, bg_, tg) && toward(b, pb, bb, tb),
                    "non-monotonic fade at {step}: ({pr},{pg},{pb}) -> ({r},{g},{b})"
                );
            }
            previous = Some((r, g, b));
            if let Some(dir) = &capture_dir {
                std::fs::write(
                    std::path::Path::new(dir).join(format!("scrim_{step:03}.bin")),
                    &bytes,
                )
                .expect("write frame");
            }
            if !bytes.is_empty() {
                last_bytes = bytes;
            }
            frames += 1;
        }
        // Settled: the final strength is exactly the full scrim and further
        // frames are byte-quiet.
        assert_eq!(
            springs.value("gate.scrim", start + Duration::from_secs(2)),
            Some(35.0)
        );
        renderer.set_scrim_strength(35);
        let settled = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(settled.is_empty(), "settled fade must be diff-quiet");
        assert!(!last_bytes.is_empty(), "the fade never painted");
        assert!(frames > 10);
        // Deterministic policy renders the identical final frame immediately.
        let det = MotionPolicy::new(true, false, true);
        let mut det_springs = SpringRegistry::new(det);
        det_springs.start("gate.scrim", spring, 0.0, 35.0, start);
        assert_eq!(det_springs.value("gate.scrim", start), Some(35.0));
    }

    /// Rank 6: the Oklab LUT scrim's settled frame is BYTE-IDENTICAL to the
    /// legacy static blend (the LUT endpoint is the legacy full scrim), the
    /// fade is monotonic in Oklab lightness (the WCAG 2.3 no-flash invariant
    /// — sRGB channels may wiggle on saturated hues, lightness never does),
    /// and the settled frame is diff-quiet. When KEPIK_M3_CAPTURE_DIR is set
    /// the raw frames are written there for visual review.
    #[test]
    fn scrim_lut_fade_settles_byte_identical_to_legacy_and_eases_in_oklab() {
        use crate::motion::{MotionPolicy, MotionScheme, SpringRegistry};
        use std::time::{Duration, Instant};

        let theme = Theme::load();
        let capability = test_capability();
        let luts = crate::color_anim::ColorLuts::build(&theme, &capability);
        let view = view_with_gate(100, true);
        let draft = ComposerDraft::new();
        // Legacy renderer (no LUTs): the static full scrim.
        let mut legacy = TerminalRenderer::new(100, 24);
        let legacy_bytes = render_frame(&mut legacy, &view, &draft, "connected");
        let mut renderer = TerminalRenderer::new(100, 24);
        renderer.set_color_luts(luts);
        renderer.set_scrim_strength(35);
        let settled = render_frame(&mut renderer, &view, &draft, "connected");
        assert_eq!(
            settled, legacy_bytes,
            "the LUT endpoint must equal the legacy full scrim byte-for-byte"
        );
        // Strength 0 through the LUT is the unscrimmed lane (compare the
        // transcript cells — the gate island itself still paints).
        let closed = view_with_gate(100, false);
        let mut reference = TerminalRenderer::new(100, 24);
        render_frame(&mut reference, &closed, &draft, "connected");
        let mut zero = TerminalRenderer::new(100, 24);
        zero.set_color_luts(crate::color_anim::ColorLuts::build(&theme, &capability));
        zero.set_scrim_strength(0);
        render_frame(&mut zero, &view, &draft, "connected");
        assert_eq!(
            transcript_bg(&zero, &view),
            transcript_bg(&reference, &closed),
            "LUT strength 0 must paint the unscrimmed lane"
        );
        // The fade: Oklab lightness moves monotonically toward the target.
        let policy = MotionPolicy::new(true, false, false);
        let mut springs = SpringRegistry::new(policy);
        let spring = MotionScheme::Expressive.effects_default();
        let start = Instant::now();
        springs.start("gate.scrim", spring, 0.0, 35.0, start);
        let capture_dir = std::env::var_os("KEPIK_M3_CAPTURE_DIR");
        if let Some(dir) = &capture_dir {
            std::fs::create_dir_all(dir).expect("capture dir");
        }
        let mut previous_l = f64::INFINITY;
        let mut last_bytes = Vec::new();
        for step in 0..=40 {
            let now = start + Duration::from_millis(step * 16);
            springs.tick(now);
            let strength = springs.value("gate.scrim", now).expect("registered");
            renderer.set_scrim_strength(strength.round() as u16);
            let bytes = render_frame(&mut renderer, &view, &draft, "connected");
            let bg = transcript_bg(&renderer, &view);
            let l = crate::color_anim::rgb_to_oklab(bg)
                .expect("scrimmed lane must stay Rgb")
                .l;
            assert!(
                l <= previous_l + 1e-9,
                "non-monotonic Oklab lightness at {step}: {previous_l} -> {l}"
            );
            previous_l = l;
            if let Some(dir) = &capture_dir {
                std::fs::write(
                    std::path::Path::new(dir).join(format!("scrim_lut_{step:03}.bin")),
                    &bytes,
                )
                .expect("write frame");
            }
            if !bytes.is_empty() {
                last_bytes = bytes;
            }
        }
        assert!(!last_bytes.is_empty(), "the LUT fade never painted");
        renderer.set_scrim_strength(35);
        let settled_again = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(
            settled_again.is_empty(),
            "settled LUT fade must be diff-quiet"
        );
    }

    /// Rank 5/6 visual evidence (opt-in): when KEPIK_M3_CAPTURE_DIR is set,
    /// writes the palette selection crossfade (Oklab LUT) and the static
    /// hover state-layer frames for review. The assertions run either way:
    /// endpoints exact, Oklab lightness monotonic, the hover wash is the
    /// sanctioned +1-rung 8% blend.
    #[test]
    fn selection_crossfade_and_state_layers_capture() {
        use crate::color_anim::{RowMotion, RowStyle, StateLayer, SurfaceId};

        let theme = Theme::load();
        let capability = test_capability();
        let luts = crate::color_anim::ColorLuts::build(&theme, &capability);
        let mut view = ViewState::new(100, 24);
        let mut palette = crate::palette::Palette::new();
        palette.sync("/");
        view.palette = Some(palette);
        let draft = ComposerDraft::new();
        let fill = theme.surface_container_high;
        let capture_dir = std::env::var_os("KEPIK_M3_CAPTURE_DIR");
        if let Some(dir) = &capture_dir {
            std::fs::create_dir_all(dir).expect("capture dir");
        }
        let mut renderer = TerminalRenderer::new(100, 24);
        renderer.set_color_luts(luts.clone());
        // Static "after": the selected row on the secondary container, the
        // next row under the 8% hover wash one rung up.
        let hover_fill = crate::color_anim::state_layer(
            theme.surface_container,
            theme.on_surface,
            StateLayer::Hover,
        );
        let mut layers = RowMotion::default();
        layers.set_row(
            SurfaceId::Palette,
            0,
            RowStyle {
                bg: theme.secondary_container,
                fg: Some(theme.on_secondary_container),
                bold: true,
            },
        );
        layers.set_row(
            SurfaceId::Palette,
            1,
            RowStyle {
                bg: hover_fill,
                fg: None,
                bold: false,
            },
        );
        renderer.set_row_motion(layers.clone());
        let static_bytes = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(!static_bytes.is_empty());
        if let Some(dir) = &capture_dir {
            std::fs::write(
                std::path::Path::new(dir).join("selection_static_layers.bin"),
                &static_bytes,
            )
            .expect("write frame");
        }
        // The Oklab crossfade: selected row base -> secondary container.
        let bg_lut = luts.selection_bg(fill).expect("selection LUT");
        let fg_lut = luts.selection_fg(fill).expect("selection ink LUT");
        assert_eq!(bg_lut.sample(0.0), fill);
        assert_eq!(bg_lut.sample(1.0), theme.secondary_container);
        let base_l = crate::color_anim::rgb_to_oklab(fill).expect("rgb").l;
        let target_l = crate::color_anim::rgb_to_oklab(theme.secondary_container)
            .expect("rgb")
            .l;
        let rising = target_l >= base_l;
        let mut previous = if rising { base_l } else { -base_l };
        let mut last = Vec::new();
        for step in 0..bg_lut.len() {
            let t = step as f64 / (bg_lut.len() - 1) as f64;
            let bg = bg_lut.sample(t);
            let mut motion = RowMotion::default();
            motion.set_row(
                SurfaceId::Palette,
                0,
                RowStyle {
                    bg,
                    fg: Some(fg_lut.sample(t)),
                    bold: true,
                },
            );
            renderer.set_row_motion(motion);
            let bytes = render_frame(&mut renderer, &view, &draft, "connected");
            let l = crate::color_anim::rgb_to_oklab(bg).expect("rgb").l;
            let directed = if rising { l } else { -l };
            assert!(directed >= previous - 1e-9, "non-monotonic at {step}");
            previous = directed;
            if let Some(dir) = &capture_dir {
                std::fs::write(
                    std::path::Path::new(dir).join(format!("selection_oklab_{step:03}.bin")),
                    &bytes,
                )
                .expect("write frame");
            }
            if !bytes.is_empty() {
                last = bytes;
            }
        }
        assert!(!last.is_empty(), "the crossfade never painted");
        // Settled crossfade + hover layer is byte-quiet on the next frame.
        renderer.set_row_motion(layers);
        let settled = render_frame(&mut renderer, &view, &draft, "connected");
        // The settled frame repaints the hover row (the crossfade frames did
        // not carry it); the frame after THAT must be quiet.
        let _ = settled;
        let quiet = render_frame(&mut renderer, &view, &draft, "connected");
        assert!(quiet.is_empty(), "settled layers must be diff-quiet");
    }

    fn assert_grapheme(renderer: &TerminalRenderer, x: usize, y: usize, expected: &str) {
        assert_eq!(
            renderer.front_buffer[y][x].content,
            super::CellContent::Grapheme(expected.into()),
            "cell {x},{y}"
        );
    }

    /// Decode the renderer's bounded CSI command set. Returned runs are the
    /// actual printable bytes after positioning/styling, not a second layout.
    fn printed_runs(output: &[u8], cols: usize, rows: usize) -> Vec<((usize, usize), String)> {
        use unicode_segmentation::UnicodeSegmentation;
        let output = std::str::from_utf8(output).unwrap();
        let mut offset = 0;
        let mut position = (0, 0);
        let mut runs = Vec::new();
        while offset < output.len() {
            let rest = &output[offset..];
            if let Some(csi) = rest.strip_prefix("\x1b[") {
                let end = csi.find(|c: char| ('@'..='~').contains(&c)).unwrap();
                let params = &csi[..end];
                let command = csi.as_bytes()[end];
                match command {
                    b'H' => {
                        let mut params = params.split(';').map(|p| p.parse::<usize>().unwrap());
                        let y = params.next().unwrap() - 1;
                        let x = params.next().unwrap() - 1;
                        assert!(
                            x < cols && y < rows,
                            "out-of-bounds cursor {x},{y}: {output:?}"
                        );
                        position = (x, y);
                    }
                    b'm' | b'J' => {}
                    b'h' | b'l' => assert_eq!(params, "?25"),
                    _ => panic!("unexpected terminal command {command}: {output:?}"),
                }
                offset += 2 + end + 1;
                continue;
            }
            let end = rest.find('\x1b').unwrap_or(rest.len());
            let text = &rest[..end];
            assert!(
                text.chars().all(|ch| !ch.is_control()),
                "unsafe content: {text:?}"
            );
            assert!(!text.is_empty(), "raw escape reached terminal: {output:?}");
            runs.push((position, text.into()));
            for grapheme in text.graphemes(true) {
                let width = UnicodeWidthStr::width(grapheme);
                assert!(width > 0, "standalone zero-width cluster: {grapheme:?}");
                assert!(
                    position.0 + width <= cols && position.1 < rows,
                    "paint crossed terminal edge at {position:?}: {text:?}"
                );
                position.0 += width;
            }
            offset += end;
        }
        runs
    }

    /// Replay the emitted ANSI bytes onto physical cells, including inherited
    /// rendition and erase behavior. This does not use the renderer's layout.
    struct AnsiScreen {
        cells: Vec<Vec<super::CellState>>,
        underlined: Vec<Vec<bool>>,
        position: (usize, usize),
        style: super::CellStyle,
        underline: bool,
    }

    impl AnsiScreen {
        fn new(cols: usize, rows: usize) -> Self {
            crossterm::style::force_color_output(true);
            Self {
                cells: vec![vec![super::CellState::default(); cols]; rows],
                underlined: vec![vec![false; cols]; rows],
                position: (0, 0),
                style: super::CellStyle::default(),
                underline: false,
            }
        }

        fn replay(&mut self, bytes: &[u8]) {
            use crossterm::style::Color;

            let output = std::str::from_utf8(bytes).unwrap();
            let mut offset = 0;
            while offset < output.len() {
                let rest = &output[offset..];
                if let Some(csi) = rest.strip_prefix("\x1b[") {
                    let end = csi.find(|c: char| ('@'..='~').contains(&c)).unwrap();
                    let params = &csi[..end];
                    match csi.as_bytes()[end] {
                        b'H' => {
                            let mut values = params
                                .split(';')
                                .map(|value| value.parse::<usize>().unwrap_or(1).max(1) - 1);
                            let y = values.next().unwrap_or(0);
                            let x = values.next().unwrap_or(0);
                            self.position = (x, y);
                        }
                        b'J' => {
                            assert_eq!(params, "2");
                            let erased = super::CellState::blank(super::CellStyle {
                                bg: self.style.bg,
                                ..super::CellStyle::default()
                            });
                            for row in &mut self.cells {
                                row.fill(erased.clone());
                            }
                            for row in &mut self.underlined {
                                row.fill(false);
                            }
                        }
                        b'm' => {
                            let values = params
                                .split(';')
                                .map(|value| value.parse::<u8>().unwrap_or(0))
                                .collect::<Vec<_>>();
                            let mut index = 0;
                            while index < values.len() {
                                match values[index] {
                                    0 => {
                                        self.style = super::CellStyle::default();
                                        self.underline = false;
                                    }
                                    1 => self.style.bold = true,
                                    3 => self.style.italic = true,
                                    4 => {
                                        self.underline = true;
                                        self.style.underline = true;
                                    }
                                    9 => self.style.strike = true,
                                    22 => self.style.bold = false,
                                    23 => self.style.italic = false,
                                    24 => {
                                        self.underline = false;
                                        self.style.underline = false;
                                    }
                                    29 => self.style.strike = false,
                                    38 | 48 => {
                                        let foreground = values[index] == 38;
                                        let color = match values[index + 1] {
                                            2 => {
                                                index += 4;
                                                Color::Rgb {
                                                    r: values[index - 2],
                                                    g: values[index - 1],
                                                    b: values[index],
                                                }
                                            }
                                            5 => {
                                                index += 2;
                                                Color::AnsiValue(values[index])
                                            }
                                            value => panic!("unsupported color mode {value}"),
                                        };
                                        if foreground {
                                            self.style.fg = color;
                                        } else {
                                            self.style.bg = color;
                                        }
                                    }
                                    39 => self.style.fg = Color::Reset,
                                    49 => self.style.bg = Color::Reset,
                                    value => panic!("unsupported SGR {value}"),
                                }
                                index += 1;
                            }
                        }
                        b'h' | b'l' => assert_eq!(params, "?25"),
                        value => panic!("unsupported CSI {value}"),
                    }
                    offset += end + 3;
                } else if rest.starts_with('\r') {
                    self.position.0 = 0;
                    offset += 1;
                } else if rest.starts_with('\n') {
                    self.position.1 += 1;
                    offset += 1;
                } else {
                    let grapheme = rest.graphemes(true).next().unwrap();
                    assert!(!grapheme.chars().any(char::is_control));
                    let width = UnicodeWidthStr::width(grapheme);
                    assert!(width > 0);
                    let cols = self.cells[0].len();
                    if self.position.0 == cols {
                        self.position.0 = 0;
                        self.position.1 += 1;
                    }
                    let (x, y) = self.position;
                    assert!(y < self.cells.len() && x + width <= cols);
                    for target in x..x + width {
                        let mut lead = target;
                        while lead > 0
                            && self.cells[y][lead].content == super::CellContent::Continuation
                        {
                            lead -= 1;
                        }
                        let end = super::cluster_end(&self.cells[y], lead);
                        for cleared in lead..end {
                            self.cells[y][cleared] = super::CellState::blank(self.style);
                            self.underlined[y][cleared] = false;
                        }
                    }
                    self.cells[y][x] = super::CellState {
                        content: super::CellContent::Grapheme(grapheme.into()),
                        style: self.style,
                    };
                    self.underlined[y][x] = self.underline;
                    for continuation in x + 1..x + width {
                        self.cells[y][continuation] = super::CellState {
                            content: super::CellContent::Continuation,
                            style: self.style,
                        };
                        self.underlined[y][continuation] = self.underline;
                    }
                    self.position.0 += width;
                    offset += grapheme.len();
                }
            }
        }

        fn assert_matches(&self, renderer: &TerminalRenderer) {
            for (y, (actual, expected)) in self.cells.iter().zip(&renderer.front_buffer).enumerate()
            {
                for (x, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                    assert_eq!(actual, expected, "physical cell {x},{y}");
                    // The replayed underline rendition must match the cell's
                    // intended style — a leak across runs shows up here.
                    assert_eq!(
                        self.underlined[y][x], expected.style.underline,
                        "inherited underline at {x},{y}"
                    );
                }
            }
        }

        fn row_text(&self, y: usize) -> String {
            self.cells[y]
                .iter()
                .filter_map(|cell| match &cell.content {
                    super::CellContent::Grapheme(text) => Some(text.as_str()),
                    super::CellContent::Continuation => None,
                })
                .collect()
        }
    }

    #[test]
    fn transcript_and_scrollbar_end_above_the_notice_band_at_40_80_120_columns() {
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        for cols in [40, 80, 120] {
            const RECORDS: usize = 40;
            let mut view = ViewState::new(cols, 24);
            // Feed already-wrapped rows (the renderer's input) so one record is
            // exactly one painted transcript row.
            view.wrapped_lines = (0..RECORDS)
                .map(|index| crate::state::RenderLine {
                    spans: vec![crate::state::StyledSpan {
                        text: format!("record-{index:02}"),
                        fg: theme.on_surface,
                        bg: None,
                        bold: false,
                        italic: false,
                        underline: false,
                        strike: false,
                    }],
                    is_user: false,
                    bg: None,
                })
                .collect();
            view.total_lines = RECORDS;
            view.max_scroll_offset = RECORDS - view.viewport_height;
            view.scroll_offset = 0;
            assert_eq!(view.viewport_height, 17);
            assert_eq!(view.field_top(), 0);
            let mut renderer = TerminalRenderer::new(cols, 24);
            let mut screen = AnsiScreen::new(usize::from(cols), 24);
            screen.replay(&render_frame(
                &mut renderer,
                &view,
                &ComposerDraft::new(),
                "daemon",
            ));
            assert!(
                screen.row_text(0).starts_with("▐") && screen.row_text(0).contains("record-00")
            );
            assert!(screen.row_text(16).contains("record-16"));
            assert_eq!(screen.row_text(17).trim(), "");
            assert!(!screen.row_text(18).contains("record-17"));
            for y in 0..24u16 {
                let edge = &screen.cells[usize::from(y)][usize::from(cols - 1)].content;
                let painted = matches!(edge, super::CellContent::Grapheme(text) if text == "▐" || text == "│");
                let hit = crate::scrollbar::scrollbar_hit_test(&view, y, cols - 1, cols, 24);
                assert_eq!(
                    hit,
                    (0..17).contains(&usize::from(y)),
                    "{cols} columns, row {y}"
                );
                assert_eq!(painted, hit, "{cols} columns, row {y}");
                assert!(!crate::scrollbar::scrollbar_hit_test(
                    &view,
                    y,
                    cols - 2,
                    cols,
                    24
                ));
            }
            assert_eq!(view.scrollbar_drag_offset(0), Some(0));
            assert_eq!(view.scrollbar_drag_offset(17), None);
        }
    }

    #[test]
    fn overlay_geometry_uses_the_field_at_40_80_120_columns() {
        const ROWS: usize = 16;
        for cols in [40, 80, 120] {
            let help = crate::help_surface::help_geometry(cols, ROWS, 100, 0)
                .unwrap()
                .panel;
            let inspector = crate::inspector::inspector_geometry(cols, ROWS, 100, false)
                .unwrap()
                .panel;
            let switcher = crate::session_switcher::switcher_geometry(cols, ROWS, 100)
                .unwrap()
                .panel;
            let gate = crate::gate_modal::gate_geometry(cols, ROWS, 1, 100)
                .unwrap()
                .panel;
            for (name, panel) in [
                ("help", help),
                ("inspector", inspector),
                ("switcher", switcher),
                ("gate", gate),
            ] {
                assert_eq!(
                    (panel.y, panel.bottom()),
                    (0, 10),
                    "{name} at {cols} columns"
                );
            }
            // The palette sits directly above the composer-docked notice band
            // and can use the top transcript row (row 0).
            let (dock_x, dock_width) = crate::state::dock_bounds(cols);
            let palette = crate::palette::palette_rect(cols, 10, dock_x, dock_width, 100).unwrap();
            assert_eq!(
                (palette.y, palette.bottom()),
                (0, 10),
                "palette at {cols} columns"
            );
        }
    }

    #[test]
    fn reclaimed_row_respects_notice_toast_error_and_gate_priority() {
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        let capability = test_capability();
        let draft = ComposerDraft::from("unsent draft");
        for cols in [40, 80, 120, 161] {
            let mut view = view_with_gate(cols, false);
            view.owner = Some("local owner".into());
            let composer = super::ComposerGeometry::for_size(cols, 24);
            let notice_y = composer.panel.y - 1;
            let mut renderer = TerminalRenderer::new(cols, 24);
            let mut screen = AnsiScreen::new(usize::from(cols), 24);
            let render = |renderer: &mut TerminalRenderer,
                          screen: &mut AnsiScreen,
                          view_state: &ViewState,
                          notice| {
                let mut output = Vec::new();
                renderer
                    .render_with_writer(
                        &mut output,
                        super::Frame {
                            view_state,
                            theme: &theme,
                            capability: &capability,
                            input_buffer: &draft,
                            connection_label: "daemon",
                            notice,
                            cols,
                            rows: 24,
                            cursor_visible: true,
                        },
                    )
                    .unwrap();
                screen.replay(&output);
                screen.assert_matches(renderer);
                // The half-block rail uses the terminal background. From the
                // next cell through the right edge, the fill must be continuous.
                if notice.is_some() {
                    let cells =
                        &renderer.front_buffer[notice_y][composer.panel.x..composer.panel.right()];
                    assert_eq!(cells[0].style.bg, crossterm::style::Color::Reset);
                    assert_grapheme(renderer, composer.panel.x, notice_y, "▐");
                    assert_ne!(cells[1].style.bg, crossterm::style::Color::Reset);
                    assert!(cells[1..]
                        .iter()
                        .all(|cell| cell.style.bg == cells[1].style.bg));
                }
                // Zero overflow outside composer_rect.x..composer_rect.right().
                for x in 0..composer.panel.x {
                    assert_eq!(
                        renderer.front_buffer[notice_y][x].style.bg,
                        crossterm::style::Color::Reset,
                        "left overflow at col {x} ({cols} cols)"
                    );
                }
                for x in composer.panel.right()..usize::from(cols) {
                    assert_eq!(
                        renderer.front_buffer[notice_y][x].style.bg,
                        crossterm::style::Color::Reset,
                        "right overflow at col {x} ({cols} cols)"
                    );
                }
                screen.row_text(notice_y)
            };
            assert!(render(&mut renderer, &mut screen, &view, None)
                .trim_end()
                .ends_with("local owner"));
            let notice = Some("daemon notice");
            let band = render(&mut renderer, &mut screen, &view, notice);
            assert!(band.contains("daemon notice"));
            assert_grapheme(&renderer, composer.panel.x, notice_y, "▐");
            assert!(screen.row_text(0).contains("user lane text"));
            renderer.set_turn_toast(Some(super::TurnToastPaint {
                outcome: crate::tool_grouping::Outcome::Ok,
                reason: "done".into(),
                new_content: false,
                blend: 1.0,
            }));
            let band = render(&mut renderer, &mut screen, &view, notice);
            assert!(band.contains("STOP done") && !band.contains("daemon notice"));
            assert_grapheme(&renderer, composer.panel.x, notice_y, "▐");
            view.latest_error = Some("Readable failure".into());
            let band = render(&mut renderer, &mut screen, &view, notice);
            assert!(band.contains("! ERROR  Readable failure"), "{band}");
            assert_grapheme(&renderer, composer.panel.x, notice_y, "▐");
            view.gate_modal = view_with_gate(cols, true).gate_modal;
            // With no local gate feedback, the error remains visible and the toast is suppressed.
            assert!(render(&mut renderer, &mut screen, &view, notice).contains("! ERROR"));
            view.gate_modal.as_mut().unwrap().notice = Some("Enter never allows");
            let band = render(&mut renderer, &mut screen, &view, notice);
            assert!(
                band.contains("Enter never allows")
                    && !band.contains("STOP done")
                    && !band.contains("ERROR")
            );
            assert!(screen.row_text(19).contains("unsent draft"));
            assert!(screen.row_text(23).ends_with("F1 help"));
        }
    }

    #[test]
    fn normal_transcript_shows_failure_reason_without_hiding_current_instructions() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view = ViewState::new(80, 24);
        view.latest_error = Some("Readable failure\x1b[2Jstill safe".into());
        let draft = ComposerDraft::from("unsent draft");
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &draft,
                    connection_label: "connected",
                    notice: Some("incidental notice"),
                    cols: 80,
                    rows: 24,
                    cursor_visible: true,
                },
            )
            .unwrap();
        let mut screen = AnsiScreen::new(80, 24);
        screen.replay(&output);
        let composer = super::ComposerGeometry::for_size(80, 24);
        let notice_y = composer.panel.y - 1;
        let visible = screen.row_text(notice_y);
        assert!(visible.contains("! ERROR  Readable failure"), "{visible}");
        assert!(visible.contains("see /info"), "{visible}");
        assert!(visible.contains("still safe"));
        // The composer-docked notice/error band owns row `composer.panel.y - 1`:
        // a hard error owns it outright, so the incidental daemon notice is
        // suppressed while the failure reason is shown.
        assert!(!visible.contains("incidental notice"));
        assert!(screen.row_text(0).trim().is_empty());
        // The hard error band is an R3 error_container surface with
        // on_error_container ink (spec §6.7), constrained to composer bounds.
        assert_eq!(
            renderer.front_buffer[notice_y][composer.panel.x].style.fg,
            theme.on_error_container
        );
        assert_eq!(
            renderer.front_buffer[notice_y][composer.panel.x + 1]
                .style
                .bg,
            theme.error_container
        );
        assert_eq!(
            renderer.front_buffer[notice_y][0].style.bg,
            crossterm::style::Color::Reset
        );
        assert!(screen.row_text(view.dock_y() + 1).contains("unsent draft"));
        screen.assert_matches(&renderer);
    }

    #[test]
    fn first_frame_erases_picker_cells_and_inherited_rendition() {
        let mut screen = AnsiScreen::new(80, 24);
        screen.replay(b"\x1b[2J\x1b[HSelect session\r\n> old-session\r\n  details: previous session\r\n\r\nNew session: Ctrl-N\x1b[4;48;2;91;32;17m");
        assert!(screen.row_text(0).contains("Select session"));
        assert!(screen.row_text(4).contains("New session"));
        let view = view_with_spans(80, vec![span("resumed transcript")]);
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &ComposerDraft::new(), "connected");
        screen.replay(&output);
        screen.assert_matches(&renderer);
        // Transcript starts cleanly at row 0 (notices dock above the composer);
        // the rail is pinned to column 0 even on a plain assistant row.
        assert_eq!(screen.row_text(0).trim(), "▐  resumed transcript");
        assert_eq!(screen.row_text(1).trim(), "");
        assert_eq!(screen.row_text(2).trim(), "");
        assert_eq!(screen.row_text(4).trim(), "");
        assert_eq!(screen.cells[0][3].style.bg, crossterm::style::Color::Reset);
    }

    /// M3 Expressive rank 4 (attributes): a markdown link paints in the
    /// accent role WITH a real underline attribute (SGR 4), so the link
    /// survives monochrome and never borrows the primary action ink.
    #[test]
    fn links_render_in_accent_with_a_real_underline() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let blocks = crate::markdown::parse_markdown("see [docs](https://example.test/a) now");
        let mut lines = Vec::new();
        for block in &blocks {
            crate::markdown::render_markdown_block(block, 76, &theme, false, &mut lines);
        }
        view.total_lines = lines.len();
        view.line_markers = vec![None; lines.len()];
        view.line_rails = vec![false; lines.len()];
        view.line_rail_inks = vec![None; lines.len()];
        view.wrapped_lines = lines;
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &ComposerDraft::new(), "connected");
        let bytes = String::from_utf8_lossy(&output);
        assert!(
            bytes.contains("\x1b[4m"),
            "link run carries no underline attribute: {bytes:?}"
        );
        let crossterm::style::Color::Rgb { r, g, b } = theme.accent else {
            panic!("test theme accent is RGB")
        };
        assert!(
            bytes.contains(&format!("\x1b[38;2;{r};{g};{b}m")),
            "link run does not paint the accent role: {bytes:?}"
        );
        // The underline belongs to the link cells only — the surrounding
        // body text stays un-underlined at the same size.
        let (row, start, end) = find_row_range(&renderer, "docs");
        for cell in &row[start..end] {
            assert_eq!(cell.style.fg, theme.accent, "link ink is the accent role");
            assert!(cell.style.underline, "link cell underlined");
            assert!(
                !cell.style.bold,
                "emphasis never changes size or weight here"
            );
        }
        let before = &row[start.saturating_sub(4)..start];
        assert!(
            before.iter().all(|cell| !cell.style.underline),
            "underline leaked into the body text before the link"
        );
    }

    /// M3 Expressive rank 4 (attributes, closes D9): a cancelled tool intent
    /// paints a REAL strikethrough (SGR 9) on the intent label while the
    /// glyph+word chip keeps the fact without color. Italic alone is not a
    /// strikethrough.
    #[test]
    fn cancelled_tool_intent_renders_real_strikethrough() {
        let theme = Theme::load();
        let entry = crate::state::LedgerEntry {
            id: "activity:cancelled".into(),
            raw_text: "operator interrupted the call".into(),
            label: Some("exec cargo publish".into()),
            kind: crate::state::EntryKind::Activity { marker: '$' },
            status: Some("cancelled".into()),
            receipt_id: None,
            diff: None,
            diff_additions: None,
            diff_deletions: None,
            output_omitted_chars: None,
        };
        let lines = crate::tool_card::card_lines(
            &entry,
            &crate::tool_card::CardContext {
                theme: &theme,
                glyph: crate::capability::GlyphTier::UnicodeSafe,
                width: 76,
                marker: '$',
                expanded: true,
            },
        );
        let mut view = ViewState::new(80, 24);
        view.total_lines = lines.len();
        view.line_markers = vec![None; lines.len()];
        view.line_rails = vec![false; lines.len()];
        view.line_rail_inks = vec![None; lines.len()];
        view.wrapped_lines = lines;
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &ComposerDraft::new(), "connected");
        let bytes = String::from_utf8_lossy(&output);
        assert!(
            bytes.contains("\x1b[9m"),
            "cancelled intent carries no strikethrough attribute: {bytes:?}"
        );
        let (row, start, end) = find_row_range(&renderer, "Command · cargo publish");
        for cell in &row[start..end] {
            assert!(cell.style.strike, "cancelled intent cell struck through");
        }
    }

    /// The painted cell range of the first row whose text contains `needle`.
    fn find_row_range(
        renderer: &TerminalRenderer,
        needle: &str,
    ) -> (Vec<super::CellState>, usize, usize) {
        for row in &renderer.front_buffer {
            let text: String = row
                .iter()
                .filter_map(|cell| match &cell.content {
                    super::CellContent::Grapheme(text) => Some(text.as_str()),
                    super::CellContent::Continuation => None,
                })
                .collect();
            if let Some(byte_start) = text.find(needle) {
                // Map byte offsets in the grapheme text back to cell indices.
                let mut cell_start = None;
                let mut cell_end = None;
                let mut offset = 0;
                for (index, cell) in row.iter().enumerate() {
                    if let super::CellContent::Grapheme(grapheme) = &cell.content {
                        if offset == byte_start {
                            cell_start = Some(index);
                        }
                        offset += grapheme.len();
                        if offset == byte_start + needle.len() {
                            cell_end = Some(index + 1);
                            break;
                        }
                    }
                }
                if let (Some(start), Some(end)) = (cell_start, cell_end) {
                    return (row.clone(), start, end);
                }
            }
        }
        panic!("no painted row contains {needle:?}");
    }

    #[test]
    fn exact_width_line_before_explicit_newline_does_not_create_phantom_row() {
        let style = super::CellStyle::default();
        let layout = super::layout_text(
            [("abcdefghijklmn\nx", style)],
            14,
            true,
            Some("abcdefghijklmn\nx".len()),
        );
        assert_eq!(layout.rows.len(), 2);
        assert_eq!(layout.rows[0].len(), 14);
        assert_eq!(layout.rows[1].len(), 1);
        assert_eq!(layout.cursor, (1, 1));
    }

    #[test]
    fn wide_cluster_at_right_edge_is_whole_or_absent_in_cells_and_bytes() {
        let draft = ComposerDraft::new();
        for (text, expected) in [
            (format!("{}界", "a".repeat(15)), true),
            (format!("{}界z", "a".repeat(16)), false),
        ] {
            let view = view_with_spans(20, vec![span(&text)]);
            let mut renderer = TerminalRenderer::new(20, 24);
            let output = render_frame(&mut renderer, &view, &draft, "daemon");
            let runs = printed_runs(&output, 20, 24);
            let transcript = runs
                .iter()
                .filter(|((_, y), _)| *y == 0)
                .map(|(_, text)| text.as_str())
                .collect::<String>();
            assert_eq!(transcript.contains('界'), expected);
            assert!(!transcript.contains('z'));
            if expected {
                assert_grapheme(&renderer, 18, 0, "界");
                assert_eq!(
                    renderer.front_buffer[0][19].content,
                    super::CellContent::Continuation
                );
                assert!(
                    transcript.ends_with('界'),
                    "continuation was emitted: {transcript:?}"
                );
            } else {
                assert_grapheme(&renderer, 19, 0, " ");
            }
        }
    }

    #[test]
    fn replacing_wide_clusters_clears_both_old_cells_without_emitting_new_continuations() {
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(20, 24);
        let initial = view_with_spans(20, vec![span("界x")]);
        let output = render_frame(&mut renderer, &initial, &draft, "daemon");
        let runs = printed_runs(&output, 20, 24);
        // The rail owns column 0; the wide header starts after the gutter.
        assert!(runs
            .iter()
            .any(|(position, text)| *position == (0, 0) && text == "▐  "));
        assert!(runs
            .iter()
            .any(|(position, text)| *position == (3, 0) && text == "界x"));

        let narrow = view_with_spans(20, vec![span("a")]);
        let output = render_frame(&mut renderer, &narrow, &draft, "daemon");
        assert_grapheme(&renderer, 3, 0, "a");
        assert_grapheme(&renderer, 4, 0, " ");
        assert_grapheme(&renderer, 5, 0, " ");
        let runs = printed_runs(&output, 20, 24);
        assert!(runs
            .iter()
            .any(|(position, text)| *position == (3, 0) && text == "a"));
        assert!(runs
            .iter()
            .any(|(position, text)| *position == (4, 0) && text == "  "));

        let shifted = view_with_spans(20, vec![span("a界")]);
        let output = render_frame(&mut renderer, &shifted, &draft, "daemon");
        let runs = printed_runs(&output, 20, 24);
        assert!(runs
            .iter()
            .any(|(position, text)| *position == (4, 0) && text == "界"));
        assert_grapheme(&renderer, 4, 0, "界");
        assert_eq!(
            renderer.front_buffer[0][5].content,
            super::CellContent::Continuation
        );
        assert!(render_frame(&mut renderer, &shifted, &draft, "daemon").is_empty());
    }

    #[test]
    fn graphemes_cross_style_spans_without_splitting_combining_or_zwj_clusters() {
        let mut second = span("\u{301}👩");
        second.bold = true;
        let view = view_with_spans(20, vec![span("e"), second, span("\u{200d}💻x")]);
        let mut renderer = TerminalRenderer::new(20, 24);
        let output = render_frame(&mut renderer, &view, &ComposerDraft::new(), "daemon");
        assert_grapheme(&renderer, 3, 0, "e\u{301}");
        assert_grapheme(&renderer, 4, 0, "👩\u{200d}💻");
        assert_eq!(
            renderer.front_buffer[0][5].content,
            super::CellContent::Continuation
        );
        assert_grapheme(&renderer, 6, 0, "x");
        assert!(!renderer.front_buffer[0][3].style.bold);
        assert!(renderer.front_buffer[0][4].style.bold);
        let runs = printed_runs(&output, 20, 24);
        assert!(runs.iter().any(|(_, text)| text.ends_with("e\u{301}")));
        assert!(runs.iter().any(|(_, text)| text == "👩\u{200d}💻"));
    }

    #[test]
    fn every_content_surface_sanitizes_controls_without_mutating_sources() {
        let payload = "a\r\n\t\x1b]\x07\x7f\u{85}\u{9b}界";
        let mut view = view_with_spans(80, vec![span(payload)]);
        view.line_markers = vec![Some('\x1b')];
        view.model = Some(payload.into());
        view.owner = Some(payload.into());
        let draft = ComposerDraft::from(payload);
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &draft, payload);
        printed_runs(&output, 80, 24);
        // The rail owns column 0; the marker cell is blanked rather than
        // painted raw (a control marker must never reach the terminal).
        assert_grapheme(&renderer, 0, 0, "▐");
        assert_grapheme(&renderer, 1, 0, " ");
        assert_grapheme(&renderer, 4, 0, "\u{fffd}");
        assert_grapheme(&renderer, 8, 20, "\u{fffd}");
        assert!(String::from_utf8(output).unwrap().contains('\u{fffd}'));
        assert_eq!(view.wrapped_lines[0].spans[0].text, payload);
        assert_eq!(view.model.as_deref(), Some(payload));
        assert_eq!(view.owner.as_deref(), Some(payload));
        assert_eq!(draft.as_str(), payload);
        assert_eq!(renderer.last_cursor_position, Some((16, 20)));
    }

    #[test]
    fn composer_uses_painted_grapheme_geometry_for_cursor_and_wrap() {
        for text in [
            "界\nxy".to_owned(),
            "e\u{301}👩\u{200d}💻x".to_owned(),
            "a".repeat(14),
            format!("{}界x", "a".repeat(13)),
            "a\t\x1b界".to_owned(),
        ] {
            let mut draft = ComposerDraft::from(text.as_str());
            let view = ViewState::new(20, 24);
            let mut renderer = TerminalRenderer::new(20, 24);
            loop {
                let output = render_frame(&mut renderer, &view, &draft, "daemon");
                printed_runs(&output, 20, 24);
                let cursor = renderer.last_cursor_position.unwrap();
                assert!(
                    (3..18).contains(&cursor.0),
                    "cursor outside draft: {cursor:?}"
                );
                assert!(
                    (19..21).contains(&cursor.1),
                    "cursor outside viewport: {cursor:?}"
                );
                if draft.cursor() < draft.as_str().len() {
                    let next = draft.as_str()[draft.cursor()..].chars().next().unwrap();
                    if !next.is_control() && next != 'a' {
                        let cell = &renderer.front_buffer[cursor.1 as usize][cursor.0 as usize];
                        assert!(
                            matches!(&cell.content, super::CellContent::Grapheme(text) if text.starts_with(next)),
                            "caret not on painted grapheme for {:?} at {}: {cell:?}",
                            draft.as_str(),
                            draft.cursor()
                        );
                    }
                }
                if !draft.move_left() {
                    break;
                }
            }
        }
    }

    #[test]
    fn multiline_composer_scrolls_inside_dock_and_follows_cursor_back_up() {
        let mut draft = ComposerDraft::from("first\nsecond\nthird\nfourth");
        let view = ViewState::new(80, 24);
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        let runs = printed_runs(&output, 80, 24);
        assert!(runs.iter().any(|(_, text)| text.contains("third")));
        assert!(runs.iter().any(|(_, text)| text.contains("fourth")));
        assert!(!runs
            .iter()
            .any(|(_, text)| text.contains("first") || text.contains("second")));
        assert_grapheme(&renderer, 4, 19, "t");
        assert_grapheme(&renderer, 4, 20, "f");
        assert_eq!(renderer.last_cursor_position, Some((10, 20)));
        for _ in 0..draft.as_str().graphemes(true).count() {
            draft.move_left();
        }
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        let runs = printed_runs(&output, 80, 24);
        assert!(runs.iter().any(|(_, text)| text.contains("first")));
        assert_grapheme(&renderer, 4, 19, "f");
        assert_grapheme(&renderer, 4, 20, "s");
        assert_eq!(renderer.last_cursor_position, Some((4, 19)));
        assert!(render_frame(&mut renderer, &view, &draft, "daemon").is_empty());
    }

    #[test]
    fn draft_wheel_changes_only_the_text_rows_and_hides_an_offscreen_caret() {
        use crate::composer::{ComposerGeometry, DraftDirection};

        let mut draft = ComposerDraft::from("first\nsecond\nthird\nfourth");
        let mut view = ViewState::new(80, 24);
        view.model = Some("gemini-4-neon".into());
        let mut renderer = TerminalRenderer::new(80, 24);
        render_frame(&mut renderer, &view, &draft, "daemon");
        let before = renderer.front_buffer.clone();
        let geometry = ComposerGeometry::for_size(80, 24);
        draft.scroll_draft(geometry.text.w, DraftDirection::Up);
        render_frame(&mut renderer, &view, &draft, "daemon");
        assert_grapheme(&renderer, 4, 19, "s");
        assert_grapheme(&renderer, 4, 20, "t");
        assert_eq!(renderer.last_cursor_visible, Some(false));
        for (y, row) in renderer.front_buffer.iter().enumerate() {
            if (geometry.text.y..geometry.text.bottom()).contains(&y) {
                assert_eq!(row[..geometry.text.x], before[y][..geometry.text.x]);
                assert_eq!(
                    row[geometry.text.right()..],
                    before[y][geometry.text.right()..]
                );
            } else {
                assert_eq!(row, &before[y]);
            }
        }

        draft.click_draft(geometry.text.w, 2, 0);
        assert_eq!(draft.cursor(), "first\nse".len());
        render_frame(&mut renderer, &view, &draft, "daemon");
        assert_grapheme(&renderer, 4, 19, "s");
        assert_eq!(renderer.last_cursor_position, Some((6, 19)));
        assert_eq!(renderer.last_cursor_visible, Some(true));
    }

    #[test]
    fn frame_storage_rotates_only_after_successful_output() {
        struct FailFlush;
        impl std::io::Write for FailFlush {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
        }
        let view = ViewState::new(80, 24);
        let mut renderer = TerminalRenderer::new(80, 24);
        let draft = ComposerDraft::from("first 界");
        let storage = |r: &TerminalRenderer| (r.front_buffer.as_ptr(), r.back_buffer.as_ptr());
        let (a, b) = storage(&renderer);
        assert!(!render_frame(&mut renderer, &view, &draft, "daemon").is_empty());
        assert_eq!(storage(&renderer), (b, a));
        assert!(render_frame(&mut renderer, &view, &draft, "daemon").is_empty());
        assert_eq!(storage(&renderer), (b, a));
        let shown = renderer.front_buffer.clone();
        let result = renderer.render_with_writer(
            &mut FailFlush,
            super::Frame {
                view_state: &view,
                theme: &Theme::load(),
                capability: &test_capability(),
                input_buffer: &ComposerDraft::from("changed"),
                connection_label: "daemon",
                notice: None,
                cols: 80,
                rows: 24,
                cursor_visible: true,
            },
        );
        assert!(result.is_err());
        assert_eq!(renderer.front_buffer, shown);
        assert_eq!(storage(&renderer), (b, a));
    }

    #[test]
    fn cursor_only_change_emits_no_text_cells() {
        let view = ViewState::new(80, 24);
        let mut draft = ComposerDraft::from("e\u{301}👩\u{200d}💻x");
        let mut renderer = TerminalRenderer::new(80, 24);
        render_frame(&mut renderer, &view, &draft, "daemon");
        draft.move_left();
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        assert!(!output.is_empty());
        assert!(printed_runs(&output, 80, 24).is_empty());
        assert_eq!(renderer.last_cursor_position, Some((7, 19)));
    }

    #[test]
    fn scrollbar_never_overwrites_a_wide_cluster_continuation() {
        let mut view = view_with_spans(20, vec![span(&format!("{}界", "a".repeat(15)))]);
        view.total_lines = 40;
        let mut renderer = TerminalRenderer::new(20, 24);
        let output = render_frame(&mut renderer, &view, &ComposerDraft::new(), "daemon");
        assert_grapheme(&renderer, 18, 1, " ");
        // Spec §6.12: the thumb is `▐` in outline ink, the track `│`.
        assert_grapheme(&renderer, 19, 1, "▐");
        let runs = printed_runs(&output, 20, 24);
        assert!(!runs
            .iter()
            .any(|((_, y), text)| *y == 1 && text.contains('界')));
    }

    #[test]
    fn resize_invalidates_even_default_cells_and_direct_same_size_resize() {
        let draft = ComposerDraft::from("界");
        let mut view = view_with_spans(20, vec![span("界")]);
        let mut renderer = TerminalRenderer::new(20, 24);
        render_frame(&mut renderer, &view, &draft, "daemon");
        renderer.resize(20, 24);
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        let runs = printed_runs(&output, 20, 24);
        assert!(output
            .windows(b"\x1b[2J".len())
            .any(|bytes| bytes == b"\x1b[2J"));
        // The full repaint invalidates and repaints every row, including blank
        // row 0 (no persistent "kern" brand).
        assert!(runs.iter().any(|(position, _)| *position == (0, 0)));
        assert!(!runs
            .iter()
            .any(|((_, y), text)| *y == 0 && text.contains("kern")));
        assert_eq!(renderer.last_cursor_position, Some((5, 19)));
        assert!(render_frame(&mut renderer, &view, &draft, "daemon").is_empty());
        // Even a row identical to the stored baseline must be sent when
        // that baseline is invalid. No unchanged-row shortcut is sound here.
        renderer.invalidated = true;
        let forced = render_frame(&mut renderer, &view, &draft, "daemon");
        assert_eq!(printed_runs(&forced, 20, 24), runs);
        view.terminal_width = 21;
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        printed_runs(&output, 21, 24);
        assert_eq!(renderer.width(), 21);
        assert_eq!(renderer.height(), 24);
        assert!(render_frame(&mut renderer, &view, &draft, "daemon").is_empty());
    }

    #[test]
    fn all_c0_del_c1_content_is_replaced_before_cells_and_bytes() {
        let controls = (0..=0x1f)
            .chain(0x7f..=0x9f)
            .map(char::from_u32)
            .collect::<Option<String>>()
            .unwrap();
        let payload = format!("a{controls}z");
        let view = view_with_spans(200, vec![span(&payload)]);
        let draft = ComposerDraft::from(payload.as_str());
        let mut renderer = TerminalRenderer::new(200, 24);
        let output = render_frame(&mut renderer, &view, &draft, &payload);
        printed_runs(&output, 200, 24);
        for row in &renderer.front_buffer {
            for cell in row {
                if let super::CellContent::Grapheme(text) = &cell.content {
                    assert!(text.chars().all(|ch| !ch.is_control()));
                }
            }
        }
        assert_eq!(draft.as_str(), payload);
    }

    #[test]
    fn raised_surfaces_fill_wide_continuations_and_clipped_tails() {
        use crossterm::style::Color;
        let theme = Theme::load();
        let mut view = view_with_spans(20, vec![span("界x")]);
        view.wrapped_lines[0].bg = Some(theme.surface_container_low);
        let draft = ComposerDraft::from("👩\u{200d}💻e\u{301}");
        let mut renderer = TerminalRenderer::new(20, 24);
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        printed_runs(&output, 20, 24);
        assert_eq!(renderer.front_buffer[0][0].style.bg, Color::Reset);
        for cell in &renderer.front_buffer[0][1..] {
            assert_eq!(cell.style.bg, theme.surface_container_low);
        }
        // Marty UX wave D4 + user polish: the slim status lane owns the LAST
        // row, below the dock, and paints text only on the terminal background.
        for cell in &renderer.front_buffer[23] {
            assert_eq!(cell.style.bg, Color::Reset);
        }
        for row in 18..22 {
            assert_grapheme(&renderer, 1, row, "▐");
            assert_eq!(renderer.front_buffer[row][1].style.fg, theme.primary);
            assert_eq!(renderer.front_buffer[row][1].style.bg, Color::Reset);
            for cell in &renderer.front_buffer[row][2..19] {
                assert_eq!(cell.style.bg, theme.surface_container_high);
            }
        }
        assert_eq!(
            renderer.front_buffer[19][4].content,
            super::CellContent::Continuation
        );
    }

    #[test]
    fn orphan_zero_width_clusters_are_visible_without_changing_source() {
        let source = "\u{301}\u{200d}";
        let draft = ComposerDraft::from(source);
        let view = ViewState::new(80, 24);
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        let runs = printed_runs(&output, 80, 24);
        assert_grapheme(&renderer, 4, 19, "\u{fffd}");
        assert!(runs.iter().any(|(_, text)| text.contains('\u{fffd}')));
        assert!(!String::from_utf8(output).unwrap().contains(source));
        assert_eq!(draft.as_str(), source);
        assert_eq!(renderer.last_cursor_position, Some((5, 19)));

        let style = super::CellStyle::default();
        let standalone = super::layout_text([(source, style)], 1, true, Some(source.len()));
        assert_eq!(
            standalone.rows[0][0].content,
            super::CellContent::Grapheme("\u{fffd}".into())
        );
        assert_eq!(standalone.cursor, (0, 1));
        let narrow = super::layout_text([("界", style)], 1, true, Some("界".len()));
        assert_eq!(
            narrow.rows[0][0].content,
            super::CellContent::Grapheme("\u{fffd}".into())
        );
        assert_eq!(narrow.cursor, (0, 1));
    }

    #[test]
    fn control_replacement_merging_with_combining_marks_keeps_cursor_mapping() {
        let view = ViewState::new(80, 24);
        for control in ["\t", "\x1b", "\x7f", "\u{85}"] {
            let text = format!("ab{control}\u{301}x");
            let mut draft = ComposerDraft::from(text.as_str());
            draft.move_left(); // before x
            draft.move_left(); // before the source's standalone combining mark
            let mut renderer = TerminalRenderer::new(80, 24);
            let output = render_frame(&mut renderer, &view, &draft, "daemon");
            printed_runs(&output, 80, 24);
            let expected_column = if control == "\t" { 10 } else { 7 };
            assert_eq!(
                renderer.last_cursor_position,
                Some((expected_column, 19)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn regression_wide_cluster_occupies_two_cells_without_shifting_following_text() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view = ViewState::new(80, 24);
        view.push_turn("界x".into(), false, &theme);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        renderer
            .render_with_writer(
                &mut Vec::new(),
                super::Frame {
                    view_state: &view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &draft,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: true,
                },
            )
            .unwrap();
        assert_eq!(
            renderer.front_buffer[0][5].content,
            super::CellContent::Grapheme("x".into())
        );
    }

    #[test]
    fn regression_composer_controls_are_not_terminal_commands() {
        let theme = Theme::load();
        let capability = test_capability();
        let view = ViewState::new(80, 24);
        let draft = ComposerDraft::from("a\n\tb\u{1b}]owned\u{7}\u{7f}\u{85}");
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &draft,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: true,
                },
            )
            .unwrap();
        for forbidden in [b'\n', b'\t', 7, 127] {
            assert!(
                !output.contains(&forbidden),
                "raw control {forbidden}: {output:?}"
            );
        }
        assert!(!output.windows(2).any(|bytes| bytes == b"\x1b]"));
        assert!(!String::from_utf8(output).unwrap().contains('\u{85}'));
    }

    #[test]
    fn notices_use_safe_bounded_cells_and_clear_without_stale_output() {
        let theme = Theme::load();
        let capability = test_capability();
        let view = ViewState::new(20, 8);
        let draft = ComposerDraft::from("draft");
        let unsafe_notice = "bad\x1b]52;clipboard\x07\n\t界";
        let mut renderer = TerminalRenderer::new(20, 8);
        let mut output = Vec::new();
        let frame = |notice| super::Frame {
            view_state: &view,
            theme: &theme,
            capability: &capability,
            input_buffer: &draft,
            connection_label: "connected",
            notice,
            cols: 20,
            rows: 8,
            cursor_visible: true,
        };
        renderer
            .render_with_writer(&mut output, frame(Some(unsafe_notice)))
            .unwrap();
        let runs = printed_runs(&output, 20, 8);
        let composer = super::ComposerGeometry::for_size(20, 8);
        let notice_y = composer.panel.y - 1;
        // The notice is one severity-marked band docked directly above the
        // composer with exact composer bounds; control bytes are dropped
        // rather than painted as replacement glyphs.
        let notice_row = runs
            .iter()
            .filter(|((_, y), _)| *y == notice_y)
            .map(|(_, text)| text.as_str())
            .collect::<String>();
        assert!(
            notice_row.contains("INFO"),
            "notice label missing: {notice_row:?}"
        );
        assert!(
            notice_row.contains("bad"),
            "notice text missing: {notice_row:?}"
        );
        assert!(
            !notice_row.contains('\u{fffd}'),
            "replacement glyph painted: {notice_row:?}"
        );
        assert!(!output.windows(2).any(|bytes| bytes == b"\x1b]"));
        assert_eq!(renderer.last_cursor_position, Some((8, 4)));
        // The notice row is a severity-toned band (spec §6.7) constrained
        // to exact composer bounds with matching left rail and zero overflow.
        assert_grapheme(&renderer, composer.panel.x, notice_y, "▐");
        assert!(
            renderer.front_buffer[notice_y][composer.panel.x + 1..composer.panel.right()]
                .iter()
                .all(|cell| cell.style.bg == theme.info_soft)
        );
        assert_eq!(
            renderer.front_buffer[notice_y][0].style.bg,
            crossterm::style::Color::Reset
        );
        assert_eq!(
            renderer.front_buffer[notice_y][19].style.bg,
            crossterm::style::Color::Reset
        );
        let mut unchanged = Vec::new();
        renderer
            .render_with_writer(&mut unchanged, frame(Some(unsafe_notice)))
            .unwrap();
        assert!(unchanged.is_empty());
        let mut cleared = Vec::new();
        renderer
            .render_with_writer(&mut cleared, frame(None))
            .unwrap();
        assert!(!cleared.is_empty());
        printed_runs(&cleared, 20, 8);
        assert!(renderer.front_buffer[notice_y].iter().all(
            |cell| matches!(&cell.content, super::CellContent::Grapheme(text) if text == " ")
        ));
        assert_eq!(draft.as_str(), "draft");
        assert_eq!(unsafe_notice, "bad\x1b]52;clipboard\x07\n\t界");
    }

    #[test]
    fn identical_frames_emit_no_output() {
        let theme = Theme::load();
        let capability = test_capability();
        let view_state = ViewState::new(80, 24);
        let input_buffer = ComposerDraft::new();
        let frame = || super::Frame {
            view_state: &view_state,
            theme: &theme,
            capability: &capability,
            input_buffer: &input_buffer,
            connection_label: "daemon",
            notice: None,
            cols: 80,
            rows: 24,
            cursor_visible: false,
        };

        let mut renderer = TerminalRenderer::new(80, 24);
        let mut first = Vec::new();
        renderer.render_with_writer(&mut first, frame()).unwrap();
        assert!(!first.is_empty());

        let mut second = Vec::new();
        renderer.render_with_writer(&mut second, frame()).unwrap();
        assert!(second.is_empty());
    }

    #[test]
    fn tiny_layout_renders_bounded_ascii_recovery_frame() {
        let theme = Theme::load();
        let mut capability = test_capability();
        capability.layout = LayoutTier::Tiny;
        let mut view_state = ViewState::new(19, 7);
        view_state.push_turn("transcript must not be painted".into(), false, &theme);
        let input_buffer = ComposerDraft::from("composer must not be painted");
        let frame = || super::Frame {
            view_state: &view_state,
            theme: &theme,
            capability: &capability,
            input_buffer: &input_buffer,
            connection_label: "daemon",
            notice: None,
            cols: 19,
            rows: 7,
            cursor_visible: true,
        };

        let mut renderer = TerminalRenderer::new(19, 7);
        let mut output = Vec::new();
        renderer.render_with_writer(&mut output, frame()).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(
            output.contains("terminal too small"),
            "recovery message missing: {output:?}"
        );
        assert!(
            output.contains("resize to continue"),
            "resize message missing: {output:?}"
        );
        // Spec §6.13: the quit chord is documented on the recovery screen.
        // The key and the words are separate runs, so read the painted cells.
        let quit_row: String = (0..19)
            .filter_map(|x| match &renderer.front_buffer[2][x].content {
                super::CellContent::Grapheme(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            quit_row.trim_start().starts_with("q quit"),
            "quit chord missing: {quit_row:?}"
        );
        assert!(!output.contains("transcript must not be painted"));
        assert!(!output.contains("composer must not be painted"));
        assert!(!output.contains("LINK daemon"));

        let mut repeated = Vec::new();
        renderer.render_with_writer(&mut repeated, frame()).unwrap();
        assert!(
            repeated.is_empty(),
            "identical tiny frame emitted output: {repeated:?}"
        );
    }

    #[test]
    fn startup_tiny_profile_recovers_after_resize_and_shrinks_safely() {
        let theme = Theme::load();
        let capability =
            CapabilityProfile::detect(false, Some("xterm-256color"), None, true, 19, 7, false);
        assert_eq!(capability.color, ColorTier::Ansi256);
        assert_eq!(capability.glyph, GlyphTier::Ascii);
        assert_eq!(capability.layout, LayoutTier::Tiny);
        assert!(!capability.alternate_screen);
        let startup_capability = capability;
        let mut view_state = ViewState::new(19, 7);
        view_state.push_turn("transcript survives resize".into(), false, &theme);
        let input_buffer = ComposerDraft::from("draft survives resize");
        let mut renderer = TerminalRenderer::new(19, 7);

        for (cols, rows) in [(19, 7), (80, 24), (19, 7)] {
            view_state.resize(cols, rows, &theme);
            renderer.resize(cols, rows);
            let frame = || super::Frame {
                view_state: &view_state,
                theme: &theme,
                capability: &capability,
                input_buffer: &input_buffer,
                connection_label: "daemon",
                notice: None,
                cols,
                rows,
                cursor_visible: true,
            };
            let mut output = Vec::new();
            renderer.render_with_writer(&mut output, frame()).unwrap();
            let runs = printed_runs(&output, cols as usize, rows as usize);
            if (cols, rows) == (19, 7) {
                assert!(runs
                    .iter()
                    .any(|(_, text)| text.contains("terminal too small")));
                assert!(runs
                    .iter()
                    .any(|(_, text)| text.contains("resize to continue")));
                assert!(!runs.iter().any(|(_, text)| text.contains("survives")));
                assert_eq!(renderer.last_cursor_visible, Some(false));
                assert_eq!(renderer.last_cursor_position, Some((0, 0)));
            } else {
                assert!(runs
                    .iter()
                    .any(|((_, y), text)| *y == 0 && text.contains("transcript survives resize")));
                assert!(runs
                    .iter()
                    .any(|((_, y), text)| *y == 19 && text.contains("draft survives resize")));
                // User polish: the prompt marker is gone in every glyph tier.
                assert!(!runs.iter().any(|(_, text)| text.contains('>')));
                assert!(!runs.iter().any(|(_, text)| text.contains('›')));
                assert!(!runs
                    .iter()
                    .any(|(_, text)| text.contains("terminal too small")));
                assert_eq!(renderer.last_cursor_visible, Some(true));
                assert_eq!(renderer.last_cursor_position, Some((25, 19)));
            }
            assert_eq!(capability, startup_capability);
            assert_eq!(view_state.turns[0].text, "transcript survives resize");
            assert_eq!(input_buffer.as_str(), "draft survives resize");
            let mut repeated = Vec::new();
            renderer.render_with_writer(&mut repeated, frame()).unwrap();
            assert!(repeated.is_empty());
        }
    }

    #[test]
    fn tiny_dimensions_have_bounded_cells_bytes_and_cursor() {
        let draft = ComposerDraft::from("界\n\x1b");
        for (cols, rows) in [(1, 1), (0, 0)] {
            let view = ViewState::new(cols, rows);
            let mut renderer = TerminalRenderer::new(cols, rows);
            let output = render_frame(&mut renderer, &view, &draft, "unsafe\x1b");
            let runs = printed_runs(&output, cols as usize, rows as usize);
            assert_eq!(renderer.front_buffer.len(), rows as usize);
            assert!(renderer
                .front_buffer
                .iter()
                .all(|row| row.len() == cols as usize));
            assert_eq!(renderer.last_cursor_visible, Some(false));
            if cols == 1 {
                assert_grapheme(&renderer, 0, 0, "t");
                assert_eq!(runs, vec![((0, 0), "t".into())]);
                assert_eq!(renderer.last_cursor_position, Some((0, 0)));
            } else {
                assert!(runs.is_empty());
                assert!(!output.windows(2).any(|bytes| bytes == b"\x1b[H"));
            }
            assert!(render_frame(&mut renderer, &view, &draft, "unsafe\x1b").is_empty());
        }
    }

    #[test]
    fn cursor_uses_draft_position_for_wide_and_multiline_text() {
        let theme = Theme::load();
        let capability = test_capability();
        let view_state = ViewState::new(80, 24);
        let input_buffer = ComposerDraft::from("界\nxy");
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();

        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();

        let expected = format!("{}", crossterm::cursor::MoveTo(6, 20)).into_bytes();
        assert!(
            output
                .windows(expected.len())
                .any(|bytes| bytes == expected),
            "cursor did not use the draft's multiline cell position: {output:?}"
        );
    }

    #[test]
    fn assistant_only_first_frame_uses_terminal_default_background() {
        let theme = Theme::load();
        let capability = test_capability();
        crossterm::style::force_color_output(true);
        let mut view_state = ViewState::new(80, 24);
        view_state.push_turn("assistant reply".into(), false, &theme);

        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();

        let mut screen = AnsiScreen::new(80, 24);
        screen.replay(b"\x1b[48;2;91;32;17m");
        screen.replay(&output);
        screen.assert_matches(&renderer);
        assert!(screen.row_text(0).contains("assistant reply"));
        for cell in &screen.cells[0] {
            assert_eq!(
                cell.style.bg,
                crossterm::style::Color::Reset,
                "assistant L0 must not inherit a raised or picker background"
            );
        }
    }

    #[test]
    fn activity_receipt_id_is_rendered_in_compact_body() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(80, 24);
        view_state.push_activity_with_receipt(
            "activity-1",
            '•',
            "tool output".into(),
            "complete",
            Some("ev:42".into()),
            &theme,
        );
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        assert!(output
            .windows(b"receipt ev:42".len())
            .any(|bytes| bytes == b"receipt ev:42"));
    }

    #[test]
    fn activity_diff_counts_render_alongside_retained_text() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(100, 24);
        view_state.push_activity_with_projection(
            "activity-1",
            '•',
            "edited".into(),
            "succeeded",
            None,
            Some("--- old\n+++ new\n-old value\n+new value\n+extra value".into()),
            None,
            &theme,
        );
        view_state.toggle_activity_details(&theme);
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(100, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 100,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let mut screen = AnsiScreen::new(100, 24);
        screen.replay(&output);
        let visible = (0..24)
            .map(|y| screen.row_text(y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(visible.contains("+2 -1"), "{visible}");
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("new value"));
        assert!(output.contains("extra value"));
    }

    #[test]
    fn activity_details_collapse_keeps_outcomes_receipts_and_diff_counts_but_not_raw_bodies() {
        let theme = Theme::load();
        let mut view = ViewState::new(120, 30);
        view.push_activity_with_projection(
            "activity-1",
            '•',
            "raw result body".into(),
            "succeeded",
            Some("receipt-42".into()),
            Some("--- old\n+++ new\n-secret old\n+secret new".into()),
            None,
            &theme,
        );
        view.push_gate(
            "gate-1",
            "operator decision".into(),
            "waiting for answer",
            &theme,
        );
        view.push_turn("assistant answer".into(), false, &theme);
        let draft = ComposerDraft::new();

        view.toggle_activity_details(&theme);
        let mut expanded_renderer = TerminalRenderer::new(120, 30);
        let expanded = String::from_utf8(render_frame(
            &mut expanded_renderer,
            &view,
            &draft,
            "daemon",
        ))
        .unwrap();
        assert!(expanded.contains("raw result body"));
        assert!(expanded.contains("secret new"));

        view.toggle_activity_details(&theme);
        let mut collapsed_renderer = TerminalRenderer::new(120, 30);
        let collapsed = String::from_utf8(render_frame(
            &mut collapsed_renderer,
            &view,
            &draft,
            "daemon",
        ))
        .unwrap();
        let mut screen = AnsiScreen::new(120, 30);
        screen.replay(collapsed.as_bytes());
        let collapsed = (0..30)
            .map(|y| screen.row_text(y))
            .collect::<Vec<_>>()
            .join("\n");
        for text in [
            "succeeded",
            "receipt receipt-42",
            "+1 -1",
            "operator decision",
            "waiting for answer",
            "assistant answer",
        ] {
            assert!(collapsed.contains(text), "missing {text}: {collapsed}");
        }
        for body in ["raw result body", "secret old", "secret new"] {
            assert!(
                !collapsed.contains(body),
                "collapsed raw body leaked: {body}"
            );
        }
        assert_eq!(
            view.line_markers
                .iter()
                .filter(|marker| **marker == Some('•'))
                .count(),
            1
        );
        assert_eq!(view.entries[0].raw_text, "raw result body");
        assert_eq!(
            view.entries[0].diff.as_deref(),
            Some("--- old\n+++ new\n-secret old\n+secret new")
        );

        view.toggle_activity_details(&theme);
        let mut restored_renderer = TerminalRenderer::new(120, 30);
        let restored = String::from_utf8(render_frame(
            &mut restored_renderer,
            &view,
            &draft,
            "daemon",
        ))
        .unwrap();
        assert!(restored.contains("raw result body"));
        assert!(restored.contains("secret new"));
    }

    /// The vertical rail is pinned to column 0 for every row kind; the kind
    /// glyph rides at the START OF THE HEADER, one cell AFTER the rail. The
    /// legacy `>` arrow is gone from the user lane, activity rows are
    /// rail-first (`▐• `, never `•▐ `), assistant rows carry the quiet spine
    /// at column 0, and text always starts at column 3 (LEDGER_GUTTER
    /// unchanged).
    #[test]
    fn user_rows_paint_rail_first_and_keep_the_gutter_at_three_cells() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_turn("user request text".into(), true, &theme);
        view.push_turn("assistant answer text".into(), false, &theme);
        view.push_activity("activity-1", '•', "tool ran".into(), "running", &theme);
        view.update_activity("activity-1", "succeeded", &theme);
        // Every line of the user lane is rail-first with no marker: the
        // spacer row that leads the lane and the text rows all carry the
        // primary rail at column 0.
        let user_text_row = view
            .wrapped_lines
            .iter()
            .position(|line| {
                line.spans
                    .iter()
                    .any(|span| span.text.contains("user request"))
            })
            .expect("user text row present");
        let activity_row = view
            .line_markers
            .iter()
            .position(|marker| *marker == Some('•'))
            .expect("activity marker row present");
        let assistant_row = view
            .wrapped_lines
            .iter()
            .position(|line| {
                line.spans
                    .iter()
                    .any(|span| span.text.contains("assistant answer"))
            })
            .expect("assistant text row present");
        assert_eq!(view.line_markers[user_text_row], None);
        assert!(view.line_rails[user_text_row]);
        // The empty spacer row that leads the user lane is rail-first too.
        assert_eq!(view.line_markers[0], None);
        assert!(view.line_rails[0]);
        assert_eq!(view.line_markers[activity_row], Some('•'));
        assert!(view.line_rails[activity_row]);

        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        render_frame(&mut renderer, &view, &draft, "daemon");
        let top = view.field_top();
        // The rail glyph sits at column 0 on the user rows; text begins at
        // column 3 (the kind slot and the gap keep the gutter three cells).
        assert_grapheme(&renderer, 0, top, "▐");
        assert_grapheme(&renderer, 0, top + user_text_row, "▐");
        assert_grapheme(&renderer, 3, top + user_text_row, "u");
        for y in [top, top + user_text_row] {
            assert_eq!(
                renderer.front_buffer[y][0].style.bg,
                crossterm::style::Color::Reset,
                "no fill is painted to the left of the rail"
            );
            assert_eq!(
                renderer.front_buffer[y][1].style.bg, theme.primary_container,
                "the user lane starts its fill immediately after the rail"
            );
            for cell in &renderer.front_buffer[y] {
                if let super::CellContent::Grapheme(text) = &cell.content {
                    assert_ne!(text.as_str(), ">", "no arrow anywhere on the user lane");
                }
            }
        }
        // Activity rows are rail-first with the kind glyph after the rail:
        // `▐• ` (the rail never moves; the marker follows it).
        assert_grapheme(&renderer, 0, top + activity_row, "▐");
        assert_grapheme(&renderer, 1, top + activity_row, "•");
        assert_grapheme(&renderer, 3, top + activity_row, "t");
        // The assistant lane paints the quiet spine at column 0 and still
        // begins its text at column 3.
        assert_grapheme(&renderer, 0, top + assistant_row, "▐");
        assert_grapheme(&renderer, 1, top + assistant_row, " ");
        assert_grapheme(&renderer, 2, top + assistant_row, " ");
        assert_grapheme(&renderer, 3, top + assistant_row, "a");
    }

    fn assert_transcript_rail_first(row: &[super::CellState], rail: &str) {
        let rail_column = row
            .iter()
            .position(|cell| cell.content == super::CellContent::Grapheme(rail.into()));
        assert_eq!(
            rail_column,
            Some(0),
            "glyph painted left of transcript rail"
        );
    }

    #[test]
    fn transcript_rail_column_is_invariant_across_row_kinds_widths_and_profiles() {
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        for cols in [40, 80, 120] {
            for glyph in [GlyphTier::UnicodeSafe, GlyphTier::Ascii] {
                for color in [ColorTier::TrueColor, ColorTier::Monochrome] {
                    let mut view = ViewState::new(cols, 80);
                    view.glyph_tier = glyph;
                    view.push_turn("assistant text".into(), false, &theme);
                    view.push_turn("user text".into(), true, &theme);
                    view.push_activity(
                        "activity:read",
                        '>',
                        "read 界.md".into(),
                        "running",
                        &theme,
                    );
                    view.push_activity("notice", '!', "notice body".into(), "unknown", &theme);
                    view.push_activity(
                        "interrupted",
                        '!',
                        "interrupted body".into(),
                        "interrupted",
                        &theme,
                    );
                    view.push_activity(
                        "uncertain",
                        '!',
                        "uncertain body".into(),
                        "uncertain",
                        &theme,
                    );
                    view.push_gate("gate", "operator decision".into(), "denied", &theme);
                    view.push_compact_receipt("compact", Some(2), Some(3), &theme);
                    // Exercise the grouped-tool projection as well as cards.
                    for id in ["group-a", "group-b"] {
                        view.push_activity(id, '>', "read group.md".into(), "running", &theme);
                        view.update_activity(id, "succeeded", &theme);
                    }
                    let capability = CapabilityProfile {
                        color,
                        glyph,
                        ..test_capability()
                    };
                    let draft = ComposerDraft::new();
                    let mut renderer = TerminalRenderer::new(cols, 80);
                    let mut output = Vec::new();
                    renderer
                        .render_with_writer(
                            &mut output,
                            super::Frame {
                                view_state: &view,
                                theme: &theme,
                                capability: &capability,
                                input_buffer: &draft,
                                connection_label: "connected",
                                notice: None,
                                cols,
                                rows: 80,
                                cursor_visible: false,
                            },
                        )
                        .unwrap();
                    let top = view.field_top();
                    assert_eq!(view.scroll_offset, 0, "fixture must show every row kind");
                    assert!(
                        top + view.wrapped_lines.len() < 76,
                        "fixture must fit the viewport"
                    );
                    let rail = if glyph == GlyphTier::Ascii {
                        "|"
                    } else {
                        "▐"
                    };
                    for index in 0..view.wrapped_lines.len() {
                        let row = &renderer.front_buffer[top + index];
                        assert_transcript_rail_first(row, rail);
                        let marker = view.line_markers[index].unwrap_or(' ');
                        assert_grapheme(&renderer, 1, top + index, &marker.to_string());
                        assert_grapheme(&renderer, 2, top + index, " ");
                    }
                    let header = view
                        .wrapped_lines
                        .iter()
                        .position(|line| {
                            line.spans
                                .iter()
                                .any(|span| span.text.contains("Read 界.md"))
                        })
                        .expect("wide-glyph tool header must remain visible");
                    assert_grapheme(&renderer, 0, top + header, rail);
                    assert_grapheme(&renderer, 1, top + header, ">");
                    assert_grapheme(&renderer, 3, top + header, "R");
                    assert_grapheme(&renderer, 8, top + header, "界");
                    assert_eq!(
                        renderer.front_buffer[top + header][9].content,
                        super::CellContent::Continuation
                    );
                    let screen: String = renderer.front_buffer[top..top + view.wrapped_lines.len()]
                        .iter()
                        .flat_map(|row| row.iter())
                        .filter_map(|cell| match &cell.content {
                            super::CellContent::Grapheme(text) => Some(text.as_str()),
                            super::CellContent::Continuation => None,
                        })
                        .collect();
                    for word in [
                        "assistant text",
                        "user text",
                        "attention",
                        "interrupted",
                        "uncertain",
                        "denied",
                        "COMPACT",
                        "Ctrl-E expand",
                    ] {
                        assert!(
                            screen.contains(word),
                            "{cols}/{glyph:?}/{color:?}: missing {word}"
                        );
                    }
                    let wire = std::str::from_utf8(&output).unwrap();
                    if glyph == GlyphTier::Ascii {
                        assert!(
                            !wire.contains('▐'),
                            "ASCII frame must use the rail fallback"
                        );
                    }
                }
            }
        }
    }

    /// Inverse regression: the invariant checker must reject a `>▐ ` ordering
    /// prefix rather than accepting a rail merely because it exists.
    #[test]
    #[should_panic(expected = "glyph painted left of transcript rail")]
    fn transcript_rail_invariant_rejects_a_kind_glyph_to_the_left() {
        let style = super::CellStyle::default();
        let row = ">▐ header"
            .chars()
            .map(|glyph| super::CellState {
                content: super::CellContent::Grapheme(glyph.into()),
                style,
            })
            .collect::<Vec<_>>();
        assert_transcript_rail_first(&row, "▐");
    }

    #[test]
    fn model_footer_stays_below_the_draft_when_it_wraps() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.model = Some("my-model-2026-11".into());
        view.session_id = Some("sess_abc_1_ab12cd".into());
        let short = crate::sessions::shortened_session_id(view.session_id.as_deref().unwrap());
        let single = ComposerDraft::from("hello");
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &single, "daemon");
        printed_runs(&output, 80, 24);
        // Session id, model, and brand all leave the header lane; only the
        // owner fact (absent here) would paint.
        let header = printed_runs(&output, 80, 24)
            .into_iter()
            .filter(|((_, y), _)| *y == 0)
            .map(|(_, text)| text)
            .collect::<String>();
        assert!(
            !header.contains(&short),
            "session id still on the header: {header:?}"
        );
        assert!(
            !header.contains("my-model-2026-11"),
            "model still on the header: {header:?}"
        );
        let chip_x = 4;
        let chip_row = view.status_row() - 2;
        assert_grapheme(&renderer, chip_x, chip_row, "m");
        assert_grapheme(&renderer, chip_x + 1, chip_row, "y");
        assert_eq!(
            renderer.front_buffer[chip_row][chip_x].style.fg,
            theme.model_ink
        );
        let wide = ComposerDraft::from("a".repeat(90));
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &wide, "daemon");
        printed_runs(&output, 80, 24);
        assert_grapheme(&renderer, chip_x, chip_row - 1, "a");
        assert_grapheme(&renderer, chip_x, chip_row, "m");
        assert_grapheme(&renderer, chip_x, chip_row + 1, "▀");
    }

    #[test]
    fn composer_footer_uses_only_confirmed_policy_and_planned_effort() {
        use crate::state::{ComposerEffectsPosture, ComposerEffort, ComposerMetadata};

        let theme = Theme::load();
        let draft = ComposerDraft::from("x".repeat(180));
        let mut view = ViewState::new(80, 24);
        view.model = Some("gemini-4-neon".into());
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut footer = |view: &ViewState| -> String {
            render_frame(&mut renderer, view, &draft, "daemon");
            let y = view.dock_y() + crate::state::DOCK_PANEL_ROWS - 1;
            renderer.front_buffer[y]
                .iter()
                .filter_map(|cell| match &cell.content {
                    super::CellContent::Grapheme(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        };

        assert!(footer(&view).trim_end().ends_with("gemini-4-neon"));
        assert!(!footer(&view).contains("Effects"));
        view.composer = Some(ComposerMetadata {
            model_revision: 1,
            effects_posture: ComposerEffectsPosture::Off,
            planned_effort: None,
            inputs: None,
        });
        assert!(footer(&view)
            .trim_end()
            .ends_with("Effects off · gemini-4-neon"));
        view.resize(24, 24, &theme);
        assert!(footer(&view).trim_end().ends_with("Off · gemini-4-neon"));

        view.model = Some("fixture-model".into());
        view.composer = Some(ComposerMetadata {
            model_revision: 2,
            effects_posture: ComposerEffectsPosture::Staged,
            planned_effort: Some(ComposerEffort::High),
            inputs: None,
        });
        assert!(!footer(&view).contains("high"));
        view.resize(80, 24, &theme);
        assert!(footer(&view)
            .trim_end()
            .ends_with("Manual · fixture-model · high"));

        view.composer = Some(ComposerMetadata {
            model_revision: 3,
            effects_posture: ComposerEffectsPosture::Project,
            planned_effort: None,
            inputs: None,
        });
        assert!(footer(&view).trim_end().ends_with("Auto · fixture-model"));

        view.composer = Some(ComposerMetadata {
            model_revision: 4,
            effects_posture: ComposerEffectsPosture::Machine,
            planned_effort: Some(ComposerEffort::Medium),
            inputs: None,
        });
        assert!(footer(&view)
            .trim_end()
            .ends_with("Full · fixture-model · medium"));
    }

    #[test]
    fn composer_rail_touches_the_panel_and_its_bottom_edge_without_left_fill() {
        let theme = Theme::load();
        let view = ViewState::new(80, 24);
        let draft = ComposerDraft::from("hello world");
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view, &draft, "daemon");
        printed_runs(&output, 80, 24);
        let dock_x = 2;
        for row in view.dock_y()..view.status_row() - 1 {
            assert_grapheme(&renderer, dock_x, row, "▐");
            assert_eq!(
                renderer.front_buffer[row][dock_x].style.fg, theme.primary,
                "accent ink must span dock row {row}"
            );
            assert_eq!(
                renderer.front_buffer[row][dock_x].style.bg,
                crossterm::style::Color::Reset,
                "the left half of the rail cell must not take the panel fill"
            );
            assert_eq!(
                renderer.front_buffer[row][dock_x + 1].style.bg,
                theme.surface_container_high,
                "the fill must meet the right half-block on dock row {row}"
            );
        }
        // No prompt arrow anywhere on the dock rows.
        for row in view.dock_y()..view.status_row() {
            for cell in &renderer.front_buffer[row] {
                if let super::CellContent::Grapheme(text) = &cell.content {
                    assert_ne!(text.as_str(), "›", "prompt arrow kept on row {row}");
                }
            }
        }
        assert_grapheme(&renderer, dock_x + 1, view.dock_y() + 1, " ");
        assert_grapheme(&renderer, dock_x + 2, view.dock_y() + 1, "h");
        let edge_y = view.status_row() - 1;
        assert_grapheme(&renderer, dock_x, edge_y, "▝");
        assert_eq!(
            renderer.front_buffer[edge_y][dock_x].style.fg,
            theme.primary
        );
        let edge = &renderer.front_buffer[edge_y];
        let right = 80 - dock_x;
        for (x, cell) in edge.iter().enumerate().take(right).skip(dock_x + 1) {
            assert_grapheme(&renderer, x, edge_y, "▀");
            assert_eq!(cell.style.fg, theme.surface_container_high);
        }
        assert!(edge
            .iter()
            .all(|cell| cell.style.bg == crossterm::style::Color::Reset));
        assert!(edge[..dock_x]
            .iter()
            .chain(&edge[right..])
            .all(|cell| cell == &super::CellState::default()));
        // The help hint no longer rides the dock's top edge.
        let top: String = renderer.front_buffer[view.dock_y()]
            .iter()
            .filter_map(|cell| match &cell.content {
                super::CellContent::Grapheme(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(!top.contains("help"), "dock edge kept the help hint: {top}");
    }

    #[test]
    fn composer_half_edge_follows_live_height_and_terminal_capabilities() {
        let theme = Theme::load();
        // A resize can reach the frame before the wrapped projection.
        let mut view = ViewState::new(80, 23);
        view.model = Some("my-model".into());
        let draft = ComposerDraft::from("x");

        for (color, glyph, rail) in [
            (ColorTier::TrueColor, GlyphTier::UnicodeSafe, "▐"),
            (ColorTier::Monochrome, GlyphTier::UnicodeSafe, "▐"),
            (ColorTier::Ansi16, GlyphTier::Ascii, "|"),
        ] {
            let capability = CapabilityProfile {
                color,
                glyph,
                ..test_capability()
            };
            let mut renderer = TerminalRenderer::new(80, 23);
            for rows in [23u16, 24, 26, 23] {
                let mut output = Vec::new();
                renderer
                    .render_to_writer(
                        &mut output,
                        super::Frame {
                            view_state: &view,
                            theme: &theme,
                            capability: &capability,
                            input_buffer: &draft,
                            connection_label: "daemon",
                            notice: None,
                            cols: 80,
                            rows,
                            cursor_visible: true,
                        },
                    )
                    .unwrap();
                let status_y = usize::from(rows - 1);
                let roomy = rows >= 24;
                let footer_y = status_y - 1 - usize::from(roomy);
                assert_grapheme(&renderer, 2, footer_y, rail);
                assert_grapheme(&renderer, 4, footer_y, "m");
                assert_grapheme(&renderer, 4, footer_y - 2, "x");
                if roomy && color == ColorTier::TrueColor {
                    assert_grapheme(&renderer, 2, status_y - 1, "▝");
                    assert_grapheme(&renderer, 3, status_y - 1, "▀");
                    assert_grapheme(&renderer, 4, status_y - 1, "▀");
                } else if roomy {
                    assert!(renderer.front_buffer[status_y - 1]
                        .iter()
                        .all(|cell| cell == &super::CellState::default()));
                }
                let status: String = printed_runs(&output, 80, usize::from(rows))
                    .into_iter()
                    .filter(|((_, y), _)| *y == status_y)
                    .map(|(_, text)| text)
                    .collect();
                assert!(
                    status.trim_end().ends_with("F1 help"),
                    "status not on the live final row at height {rows}: {status:?}"
                );
            }
        }
    }

    #[test]
    fn activity_details_do_not_change_focus_surface_or_thinking_visibility() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_turn("request".into(), true, &theme);
        view.push_activity(
            "thinking-1",
            '~',
            "private reasoning".into(),
            "thinking",
            &theme,
        );
        view.push_activity("tool-1", '•', "tool body".into(), "failed", &theme);
        view.push_turn("answer".into(), false, &theme);
        view.toggle_focus();
        let focus = super::focus_lines(&view, &test_capability());

        view.toggle_activity_details(&theme);
        assert!(view.focus_mode);
        assert!(!view.show_thinking);
        assert_eq!(super::focus_lines(&view, &test_capability()), focus);
        view.toggle_thinking(&theme);
        assert!(view.show_thinking);
        assert!(view.show_activity_details);
        assert_eq!(super::focus_lines(&view, &test_capability()), focus);
        view.toggle_focus();
        let collapsed = view
            .wrapped_lines
            .iter()
            .flat_map(|line| &line.spans)
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(collapsed.contains("Reasoning summary"));
        assert!(collapsed.contains("private reasoning"));
        view.toggle_activity_details(&theme);
        let expanded = view
            .wrapped_lines
            .iter()
            .flat_map(|line| &line.spans)
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(view.show_thinking);
        assert!(expanded.contains("private reasoning"));
    }

    #[test]
    fn thinking_heading_is_visible_but_summary_stays_collapsed_until_opened() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_activity(
            "thinking-1",
            '~',
            "bluebird summary".into(),
            "thinking",
            &theme,
        );
        let draft = ComposerDraft::new();

        let mut hidden_renderer = TerminalRenderer::new(80, 24);
        let hidden = render_frame(&mut hidden_renderer, &view, &draft, "daemon");
        let hidden = String::from_utf8(hidden).unwrap();
        assert!(hidden.contains("Reasoning summary"));
        assert!(!hidden.contains("bluebird summary"));
        assert_eq!(
            view.entries.len(),
            1,
            "rendering must not delete the ledger row"
        );

        view.toggle_thinking(&theme);
        let mut shown_renderer = TerminalRenderer::new(80, 24);
        let shown = render_frame(&mut shown_renderer, &view, &draft, "daemon");
        assert!(String::from_utf8(shown)
            .unwrap()
            .contains("bluebird summary"));
        assert_eq!(view.entries.len(), 1);
    }

    #[test]
    fn activity_then_assistant_restores_terminal_default_background() {
        let theme = Theme::load();
        let capability = test_capability();
        crossterm::style::force_color_output(true);
        let mut view_state = ViewState::new(80, 24);
        view_state.push_activity("activity-1", '•', "tool output".into(), "complete", &theme);
        view_state.toggle_activity_details(&theme);
        view_state.push_turn("assistant reply".into(), false, &theme);

        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();

        let mut screen = AnsiScreen::new(80, 24);
        screen.replay(&output);
        screen.assert_matches(&renderer);
        let activity_row = (0..24)
            .find(|&y| screen.row_text(y).contains("tool output"))
            .unwrap();
        let assistant_row = (0..24)
            .find(|&y| screen.row_text(y).contains("assistant reply"))
            .unwrap();
        assert!(activity_row < assistant_row);
        assert_eq!(
            screen.cells[activity_row][3].style.bg,
            theme.surface_container_low
        );
        assert_eq!(
            screen.cells[assistant_row][3].style.bg,
            crossterm::style::Color::Reset
        );
    }

    #[test]
    fn markdown_attributes_are_emitted_as_sgr_sequences() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(80, 24);
        view_state.push_turn("plain **bold** *italic* plain".into(), false, &theme);

        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(!output.contains("**bold**"));
        assert!(!output.contains("*italic*"));
        assert!(
            output.contains("\u{1b}[1m"),
            "bold SGR was not emitted: {output:?}"
        );
        assert!(
            output.contains("\u{1b}[3m"),
            "italic SGR was not emitted: {output:?}"
        );
        assert!(
            output.contains("\u{1b}[22m"),
            "bold reset SGR was not emitted: {output:?}"
        );
        assert!(
            output.contains("\u{1b}[23m"),
            "italic reset SGR was not emitted: {output:?}"
        );
    }

    #[test]
    fn markdown_attributes_are_emitted_on_the_correct_text_runs() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(80, 24);
        view_state.push_turn("a **bold** b *italic* c".into(), false, &theme);

        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();

        let bold_start = output.find("\u{1b}[1m").unwrap();
        let bold_text = output[bold_start..].find("bold").unwrap() + bold_start;
        let bold_end = output[bold_text..].find("\u{1b}[22m").unwrap() + bold_text;
        assert!(bold_start < bold_text && bold_text < bold_end);

        let italic_start = output.find("\u{1b}[3m").unwrap();
        let italic_text = output[italic_start..].find("italic").unwrap() + italic_start;
        let italic_end = output[italic_text..].find("\u{1b}[23m").unwrap() + italic_text;
        assert!(italic_start < italic_text && italic_text < italic_end);
    }

    #[test]
    fn footer_error_is_transport_agnostic() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(80, 24);
        view_state.set_generation(crate::GenerationState::Error);
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();

        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "connected",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();

        let output = String::from_utf8(output).unwrap();
        assert!(
            output.contains("error"),
            "footer omitted error status: {output:?}"
        );
        assert!(
            !output.contains("provider error"),
            "footer leaked provider ownership: {output:?}"
        );
    }

    #[test]
    fn structural_glyphs_follow_the_negotiated_glyph_tier() {
        let mappings = [
            ('┃', '|'),
            ('▐', '#'),
            ('│', '|'),
            ('›', '>'),
            ('◌', 'o'),
            ('⚠', '!'),
        ];
        for (unicode, ascii) in mappings {
            assert_eq!(
                super::structural_glyph(GlyphTier::Ascii, unicode, ascii),
                ascii
            );
            assert_eq!(
                super::structural_glyph(GlyphTier::UnicodeSafe, unicode, ascii),
                unicode
            );
        }
        assert_eq!(crate::surface::spinner_glyph(GlyphTier::Ascii, 0), '*');
        assert_eq!(
            crate::surface::spinner_glyph(GlyphTier::UnicodeSafe, 0),
            '⠋'
        );
    }

    #[test]
    fn ascii_profile_downgrades_renderer_glyphs_without_touching_text() {
        let theme = Theme::load();
        let mut capability = test_capability();
        capability.glyph = GlyphTier::Ascii;
        let mut view_state = ViewState::new(80, 24);
        for index in 0..20 {
            view_state.push_activity(
                format!("activity-{index}"),
                '~',
                format!("model text {index}"),
                "complete",
                &theme,
            );
        }
        view_state.set_generation(crate::GenerationState::Waiting);
        let input_buffer = ComposerDraft::from("user text");
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "connected",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(output.contains("model text 19"));
        assert!(output.contains("user text"));
        assert!(output.contains("|"));
        assert!(output.contains("#"));
        // User polish: the composer prompt marker is removed in every tier.
        assert!(!output.contains('>'));
        assert!(output.contains("o waiting for response"));
        for glyph in ['┃', '▐', '▝', '▀', '│', '›', '◌', '⚠', '⠋'] {
            assert!(
                !output.contains(glyph),
                "ASCII frame emitted {glyph:?}: {output:?}"
            );
        }
    }

    #[test]
    fn unicode_safe_profile_retains_renderer_glyphs() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(80, 24);
        for index in 0..20 {
            view_state.push_activity(
                format!("activity-{index}"),
                '~',
                format!("model text {index}"),
                "complete",
                &theme,
            );
        }
        view_state.set_generation(crate::GenerationState::Waiting);
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "connected",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(
            output.contains("▐"),
            "transcript/scrollbar thumb missing: {output:?}"
        );
        assert!(output.contains("│"), "scrollbar track missing: {output:?}");
        assert!(output.contains("◌ waiting for response"));
    }

    #[test]
    fn tiny_layout_matrix_is_bounded_ascii_at_every_supported_size() {
        let theme = Theme::load();
        let input_buffer = ComposerDraft::from("input must not be painted");
        let mut view_state = ViewState::new(19, 7);
        view_state.push_turn("transcript must not be painted".into(), false, &theme);

        for color in [
            ColorTier::Monochrome,
            ColorTier::Ansi16,
            ColorTier::Ansi256,
            ColorTier::TrueColor,
        ] {
            for glyph in [GlyphTier::Ascii, GlyphTier::UnicodeSafe] {
                let capability = CapabilityProfile {
                    color,
                    glyph,
                    layout: LayoutTier::Tiny,
                    alternate_screen: false,
                };
                for (cols, rows) in [(0, 0), (1, 1), (19, 7)] {
                    let mut renderer = TerminalRenderer::new(cols, rows);
                    let mut output = Vec::new();
                    renderer
                        .render_with_writer(
                            &mut output,
                            super::Frame {
                                view_state: &view_state,
                                theme: &theme,
                                capability: &capability,
                                input_buffer: &input_buffer,
                                connection_label: "daemon",
                                notice: None,
                                cols,
                                rows,
                                cursor_visible: true,
                            },
                        )
                        .unwrap();

                    assert!(
                        output.len() <= 512,
                        "tiny {cols}x{rows} frame was not bounded ({}) for {color:?}/{glyph:?}",
                        output.len()
                    );
                    assert!(
                        output.is_ascii(),
                        "tiny {cols}x{rows} frame emitted non-ASCII recovery output for {color:?}/{glyph:?}: {output:?}"
                    );
                    if (cols, rows) == (19, 7) {
                        let output = String::from_utf8(output).unwrap();
                        assert!(output.contains("terminal too small"));
                        assert!(output.contains("resize to continue"));
                        assert!(!output.contains("transcript must not be painted"));
                        assert!(!output.contains("input must not be painted"));
                    }
                }
            }
        }
    }

    #[test]
    fn ascii_glyph_matrix_never_emits_structural_unicode() {
        let theme = Theme::load();
        let mut view_state = ViewState::new(80, 24);
        for index in 0..20 {
            view_state.push_activity(
                format!("activity-{index}"),
                '~',
                format!("model text {index}"),
                "complete",
                &theme,
            );
        }
        view_state.set_generation(crate::GenerationState::Waiting);
        let input_buffer = ComposerDraft::from("user text");
        let structural = ['┃', '▐', '▝', '▀', '│', '›', '◌', '⚠', '⠋'];

        for color in [
            ColorTier::Monochrome,
            ColorTier::Ansi16,
            ColorTier::Ansi256,
            ColorTier::TrueColor,
        ] {
            let capability = CapabilityProfile {
                color,
                glyph: GlyphTier::Ascii,
                layout: LayoutTier::Regular,
                alternate_screen: true,
            };
            let mut renderer = TerminalRenderer::new(80, 24);
            let mut output = Vec::new();
            renderer
                .render_with_writer(
                    &mut output,
                    super::Frame {
                        view_state: &view_state,
                        theme: &theme,
                        capability: &capability,
                        input_buffer: &input_buffer,
                        connection_label: "daemon",
                        notice: None,
                        cols: 80,
                        rows: 24,
                        cursor_visible: false,
                    },
                )
                .unwrap();
            let output = String::from_utf8(output).unwrap();
            for glyph in structural {
                assert!(
                    !output.contains(glyph),
                    "ASCII profile emitted {glyph:?} for {color:?}: {output:?}"
                );
            }
        }
    }

    #[test]
    fn monochrome_semantic_spans_preserve_text_without_color_selection() {
        let theme = Theme::load();
        let capability = CapabilityProfile {
            color: ColorTier::Monochrome,
            glyph: GlyphTier::UnicodeSafe,
            layout: LayoutTier::Regular,
            alternate_screen: true,
        };
        let mut view_state = ViewState::new(80, 24);
        view_state.push_turn("semantic text **bold** and *italic*".into(), false, &theme);
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        crossterm::style::force_color_output(true);
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(output.contains("semantic text"));
        assert!(output.contains("bold"));
        assert!(output.contains("italic"));
        assert!(!output.contains("\x1b[38;"));
        assert!(!output.contains("\x1b[48;"));
        for code in [
            30, 31, 32, 33, 34, 35, 36, 37, 40, 41, 42, 43, 44, 45, 46, 47, 90, 91, 92, 93, 94, 95,
            96, 97, 100, 101, 102, 103, 104, 105, 106, 107,
        ] {
            assert!(
                !output.contains(&format!("\x1b[{code}m")),
                "monochrome semantic span selected ANSI color {code}: {output:?}"
            );
        }
    }

    #[test]
    fn identical_frame_emits_nothing_after_first_for_each_color_profile() {
        let theme = Theme::load();
        let mut view_state = ViewState::new(80, 24);
        view_state.push_turn("same frame across profiles".into(), false, &theme);
        view_state.set_generation(crate::GenerationState::Generating);
        let input_buffer = ComposerDraft::new();

        for (color, glyph) in [
            (ColorTier::Monochrome, GlyphTier::Ascii),
            (ColorTier::Ansi16, GlyphTier::Ascii),
            (ColorTier::Ansi256, GlyphTier::UnicodeSafe),
            (ColorTier::TrueColor, GlyphTier::UnicodeSafe),
        ] {
            let capability = CapabilityProfile {
                color,
                glyph,
                layout: LayoutTier::Regular,
                alternate_screen: true,
            };
            let frame = || super::Frame {
                view_state: &view_state,
                theme: &theme,
                capability: &capability,
                input_buffer: &input_buffer,
                connection_label: "daemon",
                notice: None,
                cols: 80,
                rows: 24,
                cursor_visible: false,
            };
            let mut renderer = TerminalRenderer::new(80, 24);
            let mut first = Vec::new();
            renderer.render_with_writer(&mut first, frame()).unwrap();
            assert!(
                !first.is_empty(),
                "first frame was empty for {color:?}/{glyph:?}"
            );

            let mut second = Vec::new();
            renderer.render_with_writer(&mut second, frame()).unwrap();
            assert!(
                second.is_empty(),
                "identical frame emitted output for {color:?}/{glyph:?}: {second:?}"
            );
        }
    }

    #[test]
    fn footer_shows_only_daemon_reported_usage_in_compact_ascii_form() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(80, 24);
        view_state.usage_in = Some(12);
        view_state.usage_out = Some(34);
        view_state.usage_requests = Some(2);
        // F6a4 — the lane's context fact is the CURRENT request's observation,
        // not the legacy usage aggregate: reported input with no trustworthy
        // window yet.
        view_state.context_observation = Some(crate::state::ContextObservation {
            input_tokens: 12,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
            output_tokens: Some(34),
            context_window: None,
        });
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let mut screen = AnsiScreen::new(80, 24);
        screen.replay(&output);
        let lane = screen.row_text(23);
        // Marty UX wave D4/D8: the raw USE fact left the lane for the Info tab.
        // What the lane paints is the honest context state: usage reported but
        // no catalog window yet, so "?" — never an estimated number.
        assert!(lane.contains("ctx ?"), "lane: {lane:?}");
        assert!(!lane.contains("USE 12/34"), "raw usage leaked: {lane:?}");
        assert!(!lane.contains("cost"));
    }

    #[test]
    fn footer_shows_local_unseen_row_count_and_jump_hint() {
        let mut view_state = ViewState::new(120, 24);
        view_state.pending_new_content = 3;
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(120, 24);
        let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
        let lane = printed_runs(&output, 120, 24)
            .into_iter()
            .filter(|((_, y), _)| *y == 23)
            .map(|(_, text)| text)
            .collect::<String>();
        assert!(
            lane.contains("NEW 3 · Ctrl-End latest"),
            "the new-content action hint missing from the slim lane: {lane:?}"
        );
        // The count also survives as a plain fact in the Info rows.
        let rows = crate::chrome::info_status_rows(
            &view_state,
            "connected",
            &Theme::load(),
            GlyphTier::UnicodeSafe,
            &crate::wait::WaitFacts::default(),
        );
        assert!(rows.contains(&("New content".to_owned(), "3".to_owned())));
    }

    #[test]
    fn footer_omits_plan_when_daemon_has_no_tasks() {
        let view_state = ViewState::new(80, 24);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
        let output = String::from_utf8(output).unwrap();

        assert!(
            !output.contains("PLAN "),
            "empty plan was rendered: {output:?}"
        );
    }

    #[test]
    fn footer_shows_bounded_daemon_plan_counts_without_task_text() {
        let mut view_state = ViewState::new(80, 24);
        view_state.replace_tasks(vec![
            TaskItem {
                id: Some("one".into()),
                text: "secret task text must not be rendered".into(),
                status: "done".into(),
                done_when: None,
                verification: None,
            },
            TaskItem {
                id: Some("two".into()),
                text: "another secret task".into(),
                status: "active".into(),
                done_when: None,
                verification: None,
            },
        ]);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
        let output = String::from_utf8(output).unwrap();

        assert!(
            !output.contains("PLAN "),
            "plan counts left the slim lane for the Info tab: {output:?}"
        );
        assert!(
            !output.contains("secret task"),
            "task text leaked: {output:?}"
        );
        let rows = crate::chrome::info_status_rows(
            &view_state,
            "connected",
            &Theme::load(),
            GlyphTier::UnicodeSafe,
            &crate::wait::WaitFacts::default(),
        );
        assert!(rows.contains(&("Plan".to_owned(), "1/2".to_owned())));
    }

    #[test]
    fn model_picker_renders_as_an_overlay_island_over_the_field() {
        use crate::models::{parse_catalog, ModelPicker};
        let mut view_state = ViewState::new(100, 30);
        let (entries, source, detail) = parse_catalog(&serde_json::json!({
            "source": "provider",
            "network_probed": true,
            "models": [{"id": "alpha"}, {"id": "current-model"}],
        }));
        let mut picker = ModelPicker::loading(Some("current-model"));
        picker.set_catalog(entries, source, detail);
        view_state.model_picker = Some(picker);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(100, 30);
        let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("MODEL"), "picker title missing");
        assert!(text.contains("current-model"), "current model missing");
        assert!(text.contains("type to filter"), "filter line missing");
        assert!(text.contains("Esc cancel"), "key hints missing");
    }

    #[test]
    fn help_surface_renders_a_structured_overlay_without_replacement_or_composer() {
        let mut view_state = ViewState::new(80, 24);
        view_state.open_help("");
        let draft = ComposerDraft::from("draft must remain hidden while help is open");
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("HELP"), "help title missing: {text}");
        assert!(text.contains("FILTER"), "filter row missing: {text}");
        assert!(text.contains("SHORTCUTS"), "key sections missing: {text}");
        assert!(
            text.contains("NAVIGATION"),
            "group sub-heading missing: {text}"
        );
        assert!(text.contains("Up / Down"), "key rows missing: {text}");
        assert!(text.contains("commands"), "registry counts missing: {text}");
        assert!(!text.contains("draft must remain hidden"));
        assert!(!text.contains('\u{fffd}'));
        assert!(!text.contains("Message Kern"));
    }

    #[test]
    fn help_filter_narrows_the_surface_without_touching_the_draft() {
        let mut view_state = ViewState::new(80, 24);
        view_state.open_help("");
        view_state.help_push_char('q');
        let draft = ComposerDraft::from("draft stays put");
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("q"), "query not shown: {text}");
        assert!(!text.contains("draft stays put"));
    }

    #[test]
    fn gate_modal_paints_over_the_field_and_keeps_notice_and_dock_rows() {
        let mut view_state = ViewState::new(80, 24);
        view_state.gate_modal = Some(crate::gate_modal::GateModal::new(
            kepik_types::PendingGate {
                gate_id: "1".into(),
                session_id: "s".into(),
                kind: kepik_types::GateKind::Approval,
                description: "run cargo test".into(),
                call_id: None,
                fingerprint: None,
                preview: Some("cargo test --workspace".into()),
                options: Vec::new(),
                multiple: false,
            },
        ));
        let theme = Theme::load();
        let capability = test_capability();
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        // The frame carries a notice to prove the queueing rule: while the
        // gate is open the notice row stays empty (§3.3).
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &draft,
                    connection_label: "daemon",
                    notice: Some("incidental notice"),
                    cols: 80,
                    rows: 24,
                    cursor_visible: true,
                },
            )
            .unwrap();
        let runs = printed_runs(&output, 80, 24);
        let row = |y: usize| {
            runs.iter()
                .filter(|((_, row), _)| *row == y)
                .map(|(_, text)| text.as_str())
                .collect::<String>()
        };
        let island: String = (0..view_state.notice_row()).map(row).collect();
        assert!(island.contains("APPROVAL"), "{island}");
        assert!(island.contains("cargo test --workspace"), "{island}");
        // Gate feedback, draft and status all stay outside the island.
        for y in view_state.notice_row()..24 {
            assert!(!row(y).contains("APPROVAL"), "island leaked onto row {y}");
        }
        assert!(
            !row(view_state.notice_row()).contains("incidental"),
            "notice painted while the gate was open"
        );
    }

    /// The scrim (§3.3): with a modal open, owned field fills blend toward
    /// the theme's darkest neutral, deterministically; without one they keep
    /// their rung.
    #[test]
    fn modal_open_scrims_owned_field_fills_and_deterministically() {
        let theme = Theme::load();
        let mut view = view_with_spans(80, vec![span("card row")]);
        view.wrapped_lines[0].bg = Some(theme.surface_container_low);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        render_frame(&mut renderer, &view, &draft, "daemon");
        assert_eq!(
            renderer.front_buffer[0][1].style.bg,
            theme.surface_container_low
        );

        view.palette = Some(crate::palette::Palette::new());
        let mut scrimmed = TerminalRenderer::new(80, 24);
        render_frame(&mut scrimmed, &view, &draft, "daemon");
        let expected = crate::diff_view::tone_mix(
            theme.surface_container_lowest,
            theme.surface_container_low,
            35,
        );
        assert_eq!(
            scrimmed.front_buffer[0][1].style.bg, expected,
            "owned fill was not scrimmed while a modal is open"
        );
        // The blend is deterministic: the same state renders to the same bytes.
        let mut again = TerminalRenderer::new(80, 24);
        let first = render_frame(&mut again, &view, &draft, "daemon");
        let second = render_frame(&mut again, &view, &draft, "daemon");
        assert!(!first.is_empty());
        assert!(second.is_empty(), "identical scrimmed frame emitted bytes");
    }

    #[test]
    fn empty_composer_is_blank_and_the_status_row_carries_the_help_hint() {
        let view_state = ViewState::new(80, 24);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
        let runs = printed_runs(&output, 80, 24);

        // User polish: the empty composer paints no placeholder at all —
        // the dock's draft row is blank apart from the 1-cell rail.
        let composer_row = runs
            .iter()
            .filter(|((_, y), _)| *y == view_state.dock_y() + 1)
            .map(|(_, text)| text.as_str())
            .collect::<String>();
        assert_eq!(
            composer_row.trim(),
            "▐",
            "an empty draft shows only the rail"
        );

        // The status row owns the help hint, printed once at the far right end.
        // Unit tests never negotiate the keyboard protocol, so the hint names
        // the legacy chord (`F1 help`).
        let status = runs
            .iter()
            .filter(|((_, y), _)| *y == 23)
            .map(|(_, text)| text.as_str())
            .collect::<String>();
        assert!(
            status.trim_end().ends_with("F1 help"),
            "hint is not the rightmost segment: {status:?}"
        );
        let dock_edge = runs
            .iter()
            .filter(|((_, y), _)| *y == view_state.dock_y())
            .map(|(_, text)| text.as_str())
            .collect::<String>();
        assert!(
            !dock_edge.contains("help"),
            "hint is still painted on the composer edge: {dock_edge:?}"
        );

        // User polish: the bottom fact bar is text only on the terminal
        // background (`Color::Reset`), with no well fill.
        for cell in &renderer.front_buffer[23] {
            assert_eq!(cell.style.bg, crossterm::style::Color::Reset);
        }
        assert!(!output.contains(&0x08));
        assert!(output
            .iter()
            .all(|byte| !byte.is_ascii_control() || *byte == b'\x1b'));
    }

    #[test]
    fn empty_composer_and_status_hint_stay_inside_the_surface_at_regular_widths() {
        for (cols, rows) in [(20u16, 24u16), (40, 24), (80, 24), (80, 8)] {
            let view_state = ViewState::new(cols, rows);
            let draft = ComposerDraft::new();
            let mut renderer = TerminalRenderer::new(cols, rows);
            let output = render_frame(&mut renderer, &view_state, &draft, "daemon");
            let runs = printed_runs(&output, cols as usize, rows as usize);
            assert!(runs
                .iter()
                .all(|((x, y), _)| *x < cols as usize && *y < rows as usize));
            let row_texts = |y: usize| -> String {
                runs.iter()
                    .filter(|((_, row), _)| *row == y)
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
            };
            let composer = row_texts(view_state.dock_y() + 1);
            assert_eq!(
                composer.trim(),
                "▐",
                "empty composer painted text at {cols}x{rows}: {composer:?}"
            );
            let status = row_texts(usize::from(rows - 1));
            assert!(
                unicode_width::UnicodeWidthStr::width(status.as_str()) <= cols as usize,
                "status lane overflowed {cols}x{rows}: {status:?}"
            );
            assert!(
                status.trim_end().ends_with("help") || status.trim_end().ends_with("F1"),
                "help hint missing at {cols}x{rows}: {status:?}"
            );
        }
    }

    #[test]
    fn focus_surface_is_bounded_and_excludes_unselected_payload_fields() {
        let theme = Theme::load();
        let capability = test_capability();
        let secret = "sk-live-focus-secret";
        let mut view = ViewState::new(80, 24);
        view.focus_mode = true;
        for index in 0..20 {
            view.push_turn(format!("latest transcript {index}"), false, &theme);
        }
        view.queue_depth = 2;
        view.tasks = vec![TaskItem {
            id: Some(secret.into()),
            text: format!("task payload {secret}"),
            status: "active".into(),
            done_when: Some(secret.into()),
            verification: Some(secret.into()),
        }];
        view.review = Some(crate::state::ReviewSnapshot {
            verdict: "continue".into(),
            reason: secret.into(),
            next_step: secret.into(),
            review_error: Some(secret.into()),
        });
        view.push_gate(
            secret,
            format!("raw gate preview {secret}"),
            "waiting",
            &theme,
        );
        view.usage_in = Some(12);
        view.usage_out = Some(34);
        view.usage_requests = Some(2);

        let lines = super::focus_lines(&view, &capability);
        assert!(lines.len() <= super::FOCUS_MAX_SURFACE_LINES);
        assert!(lines.iter().any(|line| line.contains("FOCUS")));
        assert!(lines
            .iter()
            .any(|line| line.contains("PLAN 0/1 · 1 remaining")));
        assert!(lines.iter().any(|line| line.contains("REVIEW continue")));
        assert!(lines
            .iter()
            .any(|line| line.contains("GATE pending waiting")));
        assert!(lines
            .iter()
            .any(|line| line.contains("USAGE in:12 out:34 req:2")));
        assert!(lines.iter().any(|line| line == "LATEST TRANSCRIPT"));
        assert!(!lines.iter().any(|line| line.contains(secret)));
        assert!(
            lines
                .iter()
                .filter(|line| line.starts_with("  latest transcript "))
                .count()
                <= super::FOCUS_MAX_TRANSCRIPT_LINES
        );

        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &ComposerDraft::new(),
                    connection_label: "daemon",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("FOCUS"));
        assert!(!output.contains(secret));
    }

    #[test]
    fn focus_reserves_request_and_latest_answer_without_tail_duplicates() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view = ViewState::new(80, 24);
        view.focus_mode = true;
        view.push_turn("first request".into(), true, &theme);
        view.push_turn("first answer".into(), false, &theme);
        view.push_turn("intermediate request".into(), true, &theme);
        view.push_turn("intermediate answer".into(), false, &theme);
        view.push_turn("latest request".into(), true, &theme);
        view.push_turn("latest answer".into(), false, &theme);

        let lines = super::focus_lines(&view, &capability);
        assert!(lines.contains(&"REQUEST first request".into()));
        assert!(lines.contains(&"LATEST ANSWER latest answer".into()));
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("first request"))
                .count(),
            1
        );
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("latest answer"))
                .count(),
            1
        );
        assert!(lines.iter().any(|line| line == "  intermediate request"));
        assert!(lines.iter().any(|line| line == "  intermediate answer"));
        assert!(lines.len() <= super::FOCUS_MAX_SURFACE_LINES);
    }

    #[test]
    fn focus_marks_missing_speech_only_when_no_matching_speech_exists() {
        let theme = Theme::load();
        let capability = test_capability();
        let empty = ViewState::new(80, 24);
        let lines = super::focus_lines(&empty, &capability);
        assert!(lines.contains(&"REQUEST unavailable".into()));
        assert!(lines.contains(&"LATEST ANSWER unavailable".into()));

        let mut assistant_only = ViewState::new(80, 24);
        assistant_only.push_turn("answer without request".into(), false, &theme);
        let lines = super::focus_lines(&assistant_only, &capability);
        assert!(lines.contains(&"REQUEST unavailable".into()));
        assert!(lines.contains(&"LATEST ANSWER answer without request".into()));
        assert!(!lines.contains(&"LATEST ANSWER unavailable".into()));
    }

    #[test]
    fn focus_keeps_error_gate_failures_and_non_done_statuses_above_transcript_limit() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view = ViewState::new(80, 24);
        view.focus_mode = true;
        view.latest_error = Some("daemon failure context".into());
        view.push_gate(
            "pending",
            "pending gate body".into(),
            "waiting for operator",
            &theme,
        );
        view.push_gate("latest", "latest gate body".into(), "denied", &theme);
        for (index, status) in [
            "failed",
            "denied",
            "not executed",
            "outcome unknown",
            "failed retry",
            "succeeded",
        ]
        .into_iter()
        .enumerate()
        {
            view.push_activity(
                format!("activity-{index}"),
                '!',
                format!("activity body {index}"),
                status,
                &theme,
            );
        }
        view.tasks = (0..8)
            .map(|index| TaskItem {
                id: None,
                text: format!("secret task {index}"),
                status: if index == 0 {
                    "done".into()
                } else {
                    format!("blocked-{index}")
                },
                done_when: None,
                verification: None,
            })
            .collect();
        view.review = Some(crate::state::ReviewSnapshot {
            verdict: "needs review".into(),
            reason: "reason".into(),
            next_step: "next".into(),
            review_error: None,
        });
        view.usage_in = Some(1);
        for index in 0..20 {
            view.push_turn(format!("latest transcript {index}"), false, &theme);
        }

        let lines = super::focus_lines(&view, &capability);
        assert!(lines.len() <= super::FOCUS_MAX_SURFACE_LINES);
        assert!(lines
            .iter()
            .any(|line| line.contains("ERROR daemon failure context")));
        assert!(lines
            .iter()
            .any(|line| line.contains("GATE pending waiting for operator · latest denied")));
        assert!(lines.iter().any(|line| line == "ACTIVITY FAILURES 5"));
        assert!(lines.iter().any(|line| line.contains("outcome unknown")));
        assert!(lines
            .iter()
            .any(|line| line == "  +1 more activity failures"));
        assert!(lines.iter().any(|line| line == "PLAN 1/8 · 7 remaining"));
        assert!(lines.iter().any(|line| line == "  +3 more non-done"));
        assert!(lines.iter().any(|line| line == "REVIEW needs review"));
        assert!(lines.iter().any(|line| line == "USAGE in:1 out:? req:?"));
        assert!(!lines.iter().any(|line| line.contains("secret task")));
        assert!(
            lines.iter().all(|line| !line.contains("latest transcript")),
            "low-priority transcript evicted before critical rows: {lines:?}"
        );
    }

    #[test]
    fn footer_shows_only_bounded_stop_reason_when_present() {
        let theme = Theme::load();
        let capability = test_capability();
        let mut view_state = ViewState::new(120, 24);
        view_state.stop_reason = Some("interrupted\nraw payload must not leak".into());
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(120, 24);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "daemon",
                    notice: None,
                    cols: 120,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();
        // Marty UX wave D4: the durable STOP badge moved to the Info tab and
        // the transient toast; the slim lane never paints it. The bounded,
        // control-free word is still built by the ONE shared builder.
        assert!(!output.contains("STOP"), "the lane kept the STOP badge");
        let word = crate::chrome::stop_badge_word(
            view_state.stop_reason.as_deref().unwrap(),
            capability.glyph,
        );
        assert!(
            word.contains("STOP interruptedraw payload must not leak"),
            "{word}"
        );
        assert!(!word.contains('\n'), "control bytes leaked: {word}");
    }

    #[test]
    fn help_view_renders_wrapped_rows_without_replacement_glyphs() {
        for cols in [40_u16, 80_u16] {
            let mut view = ViewState::new(cols, 14);
            view.open_help("/model");
            let draft = ComposerDraft::from("draft α");
            let mut renderer = TerminalRenderer::new(cols, 14);
            let output = render_frame(&mut renderer, &view, &draft, "daemon");
            let text = String::from_utf8(output).unwrap();
            assert!(!text.contains('\u{fffd}'));
            assert!(text.contains("HELP"), "help title missing at {cols} cols");
            assert!(
                text.contains("/model"),
                "filtered row missing at {cols} cols"
            );
        }
    }

    /// Marty UX wave D4: the slim status lane owns the LAST row, below the
    /// composer dock. It carries the turn word, the three-state context fact
    /// and the directory tail — and none of the old LINK/TURN/USE/STOP labels.
    #[test]
    fn slim_status_lane_paints_on_the_last_row_below_the_composer() {
        let mut view = ViewState::new(80, 24);
        view.cwd = Some("/home/marty/projects/kern".into());
        let screen = live_screen(&view, &ComposerDraft::new(), 80, 24);
        let lane = &screen[23];
        assert!(lane.contains("idle"), "turn word missing: {lane:?}");
        assert!(lane.contains("ctx –"), "context fact missing: {lane:?}");
        assert!(lane.contains("kern"), "directory tail missing: {lane:?}");
        for label in ["LINK", "TURN", "USE", "STOP"] {
            assert!(
                !lane.contains(label),
                "slim lane kept the {label} label: {lane:?}"
            );
        }
        assert_eq!(view.dock_y(), 18);
        assert_eq!(view.notice_row(), 17);
        assert_eq!(view.status_row(), 23);
        assert_eq!(view.field_end(), 17);
        assert!(
            !screen[18].contains("ctx"),
            "the dock's first row must not hold the lane: {:?}",
            screen[18]
        );
    }

    #[test]
    fn slim_lane_shows_the_offline_link_word_on_the_last_row() {
        let theme = Theme::load();
        let capability = test_capability();
        let view_state = ViewState::new(80, 24);
        let input_buffer = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(80, 24);
        let mut output = Vec::new();

        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &input_buffer,
                    connection_label: "disconnected",
                    notice: None,
                    cols: 80,
                    rows: 24,
                    cursor_visible: false,
                },
            )
            .unwrap();

        let mut screen = AnsiScreen::new(80, 24);
        screen.replay(&output);
        // D4: the lane is the last row (rows - 1). Offline never claims a live
        // generation state: the word is "link down" in the error voice, and the
        // connection label itself lives in the Info tab now.
        let lane = screen.row_text(23);
        assert!(
            lane.contains("link down"),
            "slim lane did not show the offline link word: {lane:?}"
        );
        let word_x = lane.find("link down").expect("word present");
        assert_eq!(
            renderer.front_buffer[23][word_x].style.fg, theme.error,
            "the offline word must wear the error voice"
        );
    }

    /// Replay one full frame onto physical cells and return every row.
    fn live_screen(view: &ViewState, draft: &ComposerDraft, cols: u16, rows: u16) -> Vec<String> {
        let mut renderer = TerminalRenderer::new(cols, rows);
        let output = render_frame(&mut renderer, view, draft, "connected");
        let mut screen = AnsiScreen::new(usize::from(cols), usize::from(rows));
        screen.replay(&output);
        screen.assert_matches(&renderer);
        (0..usize::from(rows)).map(|y| screen.row_text(y)).collect()
    }

    #[test]
    fn a_reasoning_card_paints_its_states_at_80x24_and_120x40() {
        use crate::prefs::ReasoningView;
        let theme = Theme::load();
        for (cols, rows) in [(80u16, 24u16), (120, 40)] {
            let mut view = ViewState::new(cols, rows);
            view.set_reasoning_view(ReasoningView::Auto, &theme);
            view.push_turn("question".into(), true, &theme);
            let delta = |text| crate::reasoning::ReasoningDelta {
                id: "thinking:s:t:r".into(),
                response_id: "r",
                text,
                raw: true,
                elapsed_ms: Some(12_000),
            };
            view.apply_reasoning(delta("Compare **both** files.\n\n- first\n"), false, &theme);
            let draft = ComposerDraft::new();
            let live = live_screen(&view, &draft, cols, rows);
            let row = live
                .iter()
                .position(|line| line.starts_with("▐▾ Reasoning  "))
                .unwrap_or_else(|| panic!("{cols}x{rows}\n{}", live.join("\n")));
            assert!(live[row + 1].starts_with("▐  Compare both files."));
            assert!(live[row + 3].contains("first"), "{}", live.join("\n"));
            assert!(!live.join("\n").contains("12 s"));

            view.push_turn("The answer".into(), false, &theme);
            view.finish_thinking(&theme);
            let mut renderer = TerminalRenderer::new(cols, rows);
            render_frame(&mut renderer, &view, &draft, "connected");
            let done = live_screen(&view, &draft, cols, rows);
            assert!(
                done[row].starts_with("▐▸ Reasoned for 12 s  "),
                "{}",
                done.join("\n")
            );
            assert!(!done.join("\n").contains("Compare"));
            assert!(done[row + 1].contains("The answer"));
            let heading = &renderer.front_buffer[row][3].style;
            assert_eq!(heading.fg, theme.on_surface_variant);
            assert_eq!(heading.bg, theme.surface_container_low);
            assert!(view.toggle_thinking_card("thinking:s:t:r", &theme));
            let reopened = live_screen(&view, &draft, cols, rows);
            assert!(reopened[row + 1].contains("Compare both files."));
            println!(
                "{cols}x{rows}\n{}\n{}\n{}",
                live.join("\n"),
                done.join("\n"),
                reopened.join("\n")
            );
        }
    }

    /// Regression for the real-PTY capture of `/` showing only the composer:
    /// the palette must stay visible at every terminal height that is not
    /// the "too small" recovery frame, not just the roomy 24-row case.
    #[test]
    fn slash_palette_is_visible_at_every_non_tiny_height() {
        for rows in 8..=40u16 {
            let mut view = ViewState::new(80, rows);
            view.palette = Some(crate::palette::Palette::new());
            let draft = ComposerDraft::from("/");
            let screen = live_screen(&view, &draft, 80, rows);
            let text = screen.join("\n");
            assert!(text.contains("/help"), "rows={rows}: no palette\n{text}");
            assert!(
                text.contains("Tab complete"),
                "rows={rows}: no palette keys\n{text}"
            );
            let composer = &screen[view.dock_y() + 1];
            assert!(composer.contains('/'), "rows={rows}: composer\n{text}");
            assert!(
                !composer.contains('›'),
                "rows={rows}: prompt arrow kept\n{text}"
            );
        }
    }

    #[test]
    fn short_slash_palette_shows_selection_filter_count_and_unavailable_reason() {
        let mut view = ViewState::new(80, 9);
        let mut palette = crate::palette::Palette::new();
        palette.sync("/m");
        view.palette = Some(palette);
        let text = live_screen(&view, &ComposerDraft::from("/m"), 80, 9).join("\n");
        assert!(text.contains("▸ /model"), "{text}");
        assert!(text.contains("6/37"), "{text}");

        let mut palette = crate::palette::Palette::new();
        palette.sync("/und");
        view.palette = Some(palette);
        let text = live_screen(&view, &ComposerDraft::from("/und"), 80, 9).join("\n");
        assert!(
            text.contains("/undo") && !text.contains("unavailable:"),
            "{text}"
        );

        let mut palette = crate::palette::Palette::new();
        palette.sync("/zzzz");
        view.palette = Some(palette);
        let text = live_screen(&view, &ComposerDraft::from("/zzzz"), 80, 9).join("\n");
        assert!(text.contains("No matching command"), "{text}");
    }

    #[test]
    fn short_slash_palette_fallback_is_ascii_and_bounded_in_ascii_tier() {
        let theme = Theme::load();
        let mut capability = test_capability();
        capability.glyph = GlyphTier::Ascii;
        let mut view = ViewState::new(40, 9);
        view.palette = Some(crate::palette::Palette::new());
        let draft = ComposerDraft::from("/");
        let mut renderer = TerminalRenderer::new(40, 9);
        let mut output = Vec::new();
        renderer
            .render_with_writer(
                &mut output,
                super::Frame {
                    view_state: &view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &draft,
                    connection_label: "connected",
                    notice: None,
                    cols: 40,
                    rows: 9,
                    cursor_visible: true,
                },
            )
            .unwrap();
        let mut screen = AnsiScreen::new(40, 9);
        screen.replay(&output);
        // At 9 rows the palette island (or its one-row strip) paints above
        // the status row; the selected command and the registry count must
        // both be visible, ASCII, and inside the surface.
        // At 9 rows neither the island nor a list row fits, so the one-row
        // strip paints directly above the status row. It must show the
        // selected command and the registry count, ASCII and bounded.
        let strip = (1..5)
            .map(|y| screen.row_text(y))
            .find(|row| row.contains("/help"))
            .unwrap_or_else(|| {
                panic!(
                    "palette row missing; screen:\n{}",
                    (0..9)
                        .map(|y| screen.row_text(y))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            });
        assert!(strip.contains("> /help"), "{strip}");
        let all = (1..5).map(|y| screen.row_text(y)).collect::<String>();
        assert!(all.contains("37/37"), "{all}");
        assert!(strip.is_ascii(), "{strip}");
        assert!(UnicodeWidthStr::width(strip.as_str()) <= 40, "{strip}");
    }

    /// F1 help and every inspector tab must render something visible from
    /// the minimum non-tiny height up; the scripted captures that showed a
    /// bare composer were taken before the surface could appear.
    #[test]
    fn help_and_inspector_surfaces_are_visible_at_every_non_tiny_height() {
        for rows in 8..=30u16 {
            let mut view = ViewState::new(80, rows);
            view.open_help("");
            view.latest_error = Some("failure".into());
            let frame = live_screen(&view, &ComposerDraft::new(), 80, rows);
            assert!(
                frame[view.notice_row()].contains("ERROR"),
                "help covers error at {rows} rows"
            );
            let text = frame[..view.notice_row()].join("\n");
            assert!(text.contains("HELP"), "help rows={rows}\n{text}");

            for tab in [
                crate::inspector::InspectorTab::Tasks,
                crate::inspector::InspectorTab::Review,
                crate::inspector::InspectorTab::Debug,
            ] {
                let mut view = ViewState::new(80, rows);
                crate::inspector::open_tab(&mut view.inspector, tab);
                let text = live_screen(&view, &ComposerDraft::new(), 80, rows).join("\n");
                assert!(
                    text.contains("Esc close"),
                    "inspector {tab:?} rows={rows}\n{text}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tb_responsive_tests {
    use super::TerminalRenderer;
    use crate::capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier};
    use crate::theme::ThemeMode;
    use crate::{ComposerDraft, Theme, ViewState};

    fn frame(cols: u16, rows: u16, glyph: GlyphTier, error: Option<&str>) -> String {
        let theme = Theme::load();
        let mut view = ViewState::new(cols, rows);
        view.latest_error = error.map(str::to_owned);
        let capability = CapabilityProfile {
            color: ColorTier::Monochrome,
            glyph,
            layout: if cols < 60 {
                LayoutTier::Compact
            } else {
                LayoutTier::Regular
            },
            alternate_screen: false,
        };
        let mut renderer = TerminalRenderer::new(cols, rows);
        let mut out = Vec::new();
        renderer
            .render_with_writer(
                &mut out,
                super::Frame {
                    view_state: &view,
                    theme: &theme,
                    capability: &capability,
                    input_buffer: &ComposerDraft::new(),
                    connection_label: "connected",
                    notice: None,
                    cols,
                    rows,
                    cursor_visible: false,
                },
            )
            .unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn term_dumb_markdown_uses_ascii_boxes_rules_quotes_and_lists() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 30);
        view.push_turn(
            "# Heading\n\n> quoted\n\n- item\n\n```rust\nlet x = 1;\n```\n\n---".into(),
            false,
            &theme,
        );
        view.set_glyph_tier(GlyphTier::Ascii, &theme);
        let rendered: String = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
            .collect();
        assert!(rendered.contains("+--"), "{rendered}");
        assert!(rendered.contains("|   let x"), "{rendered}");
        assert!(rendered.contains("- item"), "{rendered}");
        assert!(!rendered.contains('┌'));
        assert!(!rendered.contains('│'));
        assert!(!rendered.contains('─'));
    }

    /// Strip the renderer's bounded CSI set, leaving painted text in paint
    /// order. Tiered runs (key caps vs actions) split on SGR boundaries, so
    /// text assertions must read the concatenated glyphs, not raw bytes.
    fn visible_text(frame: &str) -> String {
        let mut out = String::new();
        let mut chars = frame.chars();
        while let Some(ch) = chars.next() {
            if ch == '\u{1b}' {
                // Skip the CSI intro byte, then the parameters up to the
                // final byte (0x40..=0x7E).
                if chars.next() != Some('[') {
                    continue;
                }
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn centered_dock_tracks_live_width_across_resize() {
        let theme = Theme::stock_for_tests(ThemeMode::Dark);
        // Keep the startup capability fixed while exercising narrow, regular
        // and capped dock widths in both directions.
        let capability = CapabilityProfile {
            color: ColorTier::Monochrome,
            glyph: GlyphTier::Ascii,
            layout: LayoutTier::Regular,
            alternate_screen: false,
        };
        let mut view = ViewState::new(79, 24);
        view.model = Some("test-model".into());
        let draft = ComposerDraft::from("界x");
        let mut renderer = TerminalRenderer::new(79, 24);

        for (cols, dock_x, dock_width) in [(41, 1, 39), (80, 2, 76), (160, 24, 112), (41, 1, 39)] {
            view.resize(cols, 24, &theme);
            let mut output = Vec::new();
            renderer
                .render_with_writer(
                    &mut output,
                    super::Frame {
                        view_state: &view,
                        theme: &theme,
                        capability: &capability,
                        input_buffer: &draft,
                        connection_label: "connected",
                        notice: None,
                        cols,
                        rows: 24,
                        cursor_visible: false,
                    },
                )
                .unwrap();

            let right = dock_x + dock_width;
            for row in view.dock_y()..view.status_row() - 1 {
                let cells = &renderer.front_buffer[row];
                assert_eq!(cells.len(), cols as usize);
                assert!(matches!(
                    &cells[dock_x].content,
                    super::CellContent::Grapheme(text) if text == "|"
                ));
                assert_eq!(cells[dock_x].style.fg, theme.primary);
                assert_eq!(cells[dock_x + 1].style.bg, theme.surface_container_high);
                assert_eq!(
                    cells[right - 1].style.bg,
                    theme.surface_container_high,
                    "dock row {row} must fill its current live width at {cols} columns"
                );
                assert!(cells[..dock_x]
                    .iter()
                    .chain(&cells[right..])
                    .all(|cell| cell.style.bg == crossterm::style::Color::Reset));
            }
            assert!(renderer.front_buffer[view.status_row() - 1]
                .iter()
                .all(|cell| cell == &super::CellState::default()));
            let draft_x = dock_x + 2;
            assert_eq!(
                renderer.front_buffer[19][draft_x].content,
                super::CellContent::Grapheme("界".into())
            );
            assert_eq!(
                renderer.front_buffer[19][draft_x + 1].content,
                super::CellContent::Continuation
            );
            assert_eq!(
                renderer.front_buffer[21][draft_x].content,
                super::CellContent::Grapheme("t".into())
            );
            assert_eq!(renderer.front_buffer[21][draft_x].style.fg, theme.model_ink);
            assert_eq!(
                renderer.last_cursor_position,
                Some((draft_x as u16 + 3, 19))
            );
        }
    }

    #[test]
    fn compact_layout_drops_dock_width_without_crushing_the_field() {
        let compact = visible_text(&frame(60, 30, GlyphTier::Ascii, None));
        // D2: exactly the help chord survives on the hint line — the suggest
        // key and the interrupt chord are documented in help, not the bar.
        assert!(compact.contains("F1 help"), "{compact}");
        assert!(!compact.contains("Ctrl-C"), "{compact}");
        assert!(!compact.contains("Ctrl-J"), "{compact}");
    }

    #[test]
    fn error_line_names_recovery_and_is_not_color_only_in_monochrome() {
        let output = frame(80, 30, GlyphTier::Ascii, Some("Readable failure"));
        assert!(output.contains("! ERROR"), "{output}");
        assert!(output.contains("see /info"), "{output}");
        assert!(!output.contains("ERROR: Readable failure"), "{output}");
    }

    /// The error band used to head-truncate, dropping exactly the actionable
    /// cause at narrow widths. The tail of the message (the cause) must
    /// survive, marked with a leading ellipsis.
    #[test]
    fn error_band_keeps_the_actionable_cause_tail_at_narrow_widths() {
        let cause = "provider stream could not start: provider configuration error: builder error: relative URL without a base";
        let output = frame(60, 24, GlyphTier::Ascii, Some(cause));
        assert!(
            output.contains("relative URL without a base"),
            "the actionable cause must survive at 60 columns: {output}"
        );
        assert!(
            output.contains('~'),
            "the ASCII truncation marker must be visible, not silent: {output}"
        );
        let unicode = frame(60, 24, GlyphTier::UnicodeSafe, Some(cause));
        assert!(
            unicode.contains("relative URL without a base") && unicode.contains('…'),
            "the Unicode truncation marker must survive at 60 columns: {unicode}"
        );
    }

    #[test]
    fn error_recovery_hint_is_bounded_at_60_columns() {
        let output = frame(60, 30, GlyphTier::Ascii, Some(&"failure ".repeat(100)));
        assert!(output.contains("see /info"), "{output}");
    }
}

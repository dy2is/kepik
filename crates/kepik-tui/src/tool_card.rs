//! Compact tool cards for activity ledger rows (M3E §7.1–7.3).
//!
//! A card is the tool's intent headline plus a status chip, then (when the
//! details policy allows) the bounded result body and the parsed diff. The
//! outcome is always a word; tone and glyph only reinforce it, so monochrome
//! and ASCII terminals lose nothing. Refusals say `refused` (keeping the
//! daemon's own word beside it), timeouts carry a next action, and uncertain
//! outcomes always point at the daemon/session.

use crate::capability::GlyphTier;
use crate::diff_view::{
    clip_cells, diff_rows, parse_unified_diff, split_row, wrap_cells, wrap_words, DiffOptions,
};
use crate::state::{LedgerEntry, RenderLine, StyledSpan};
use crate::surface::structural_glyph;
use crate::theme::Theme;
use crossterm::style::Color;
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

/// Outcome families, shared with the grouping projection so a card and its
/// group summary can never disagree about a status. Every family maps to an
/// explicit word on screen; the daemon's own status word is kept in the chip.
pub(crate) use crate::tool_grouping::{classify_status, Outcome};

/// The word painted in the chip: the daemon's status verbatim, or an
/// explicit phrase when the daemon gave none.
fn status_word(status: Option<&str>) -> String {
    match status.map(str::trim) {
        None | Some("") => "outcome unknown".to_owned(),
        Some(word) => word.chars().filter(|c| !c.is_control()).take(40).collect(),
    }
}

/// A quiet kind word for rows that carry no intent label (legacy frames and
/// rows pushed already-complete). It names the ledger register, not a tool.
fn kind_word(marker: char) -> &'static str {
    match marker {
        '$' => "command",
        '<' => "edit",
        '>' => "tool",
        '!' => "attention",
        _ => "activity",
    }
}

/// Fit the outcome chip into `budget` cells. `split_row` never paints a
/// right side wider than the row, so a chip that does not fit would vanish
/// outright — and with it the outcome word. The glyph always survives; the
/// daemon's own word yields first, with an explicit ellipsis.
fn fit_chip(glyph_word: &str, word: &str, budget: usize, glyph: GlyphTier) -> String {
    let full = format!(" {glyph_word} {word} ");
    if full.width() <= budget {
        return full;
    }
    let labelled_minimum = glyph_word.width() + 3;
    if budget >= labelled_minimum {
        let word_budget = budget - labelled_minimum;
        return format!(" {glyph_word} {} ", clip_cells(word, word_budget, glyph));
    }
    clip_cells(glyph_word, budget, glyph)
}

fn span(text: impl Into<String>, fg: Color, bg: Option<Color>, bold: bool) -> StyledSpan {
    StyledSpan {
        text: text.into(),
        fg,
        bg,
        bold,
        italic: false,
        underline: false,
        strike: false,
    }
}

fn padded(
    mut spans: Vec<StyledSpan>,
    width: usize,
    fg: Color,
    bg: Option<Color>,
) -> Vec<StyledSpan> {
    let used: usize = spans.iter().map(|s| s.text.width()).sum();
    if used < width {
        spans.push(span(" ".repeat(width - used), fg, bg, false));
    }
    spans
}

/// Card presentation inputs that are not part of the ledger entry.
pub(crate) struct CardContext<'a> {
    pub(crate) theme: &'a Theme,
    pub(crate) glyph: GlyphTier,
    pub(crate) width: usize,
    pub(crate) marker: char,
    /// Whether bodies are visible (the Ctrl-E details policy already
    /// applied: failures and unknown outcomes are always expanded).
    pub(crate) expanded: bool,
}

/// Semantic DeepThink vNext card kind recognized on activity ledger entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeepThinkCardKind {
    FalsificationProbe,
    ScratchpadSnapshot,
}

fn detect_deepthink_card(entry: &LedgerEntry) -> Option<DeepThinkCardKind> {
    if entry.id.starts_with("dt-probe:") {
        return Some(DeepThinkCardKind::FalsificationProbe);
    }
    if entry.id.starts_with("dt-scratch:") {
        return Some(DeepThinkCardKind::ScratchpadSnapshot);
    }
    let label = entry.label.as_deref().unwrap_or("").trim();
    if label.starts_with("dt_probe") || label.starts_with("probe ") {
        return Some(DeepThinkCardKind::FalsificationProbe);
    }
    if label.starts_with("dt_scratch") || label.starts_with("scratch ") {
        return Some(DeepThinkCardKind::ScratchpadSnapshot);
    }
    None
}

/// Extract a reported MinHash source-independence ratio `[sources:I/T]` from
/// label or body text. Only explicit numeric pairs are parsed; nothing is
/// estimated or fabricated.
fn parse_source_independence_badge(text: &str) -> Option<(u32, u32)> {
    let marker = "[sources:";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest.find(']')?;
    let pair = &rest[..end];
    let (ind, tot) = pair.split_once('/')?;
    let ind = ind.trim().parse::<u32>().ok()?;
    let tot = tot.trim().parse::<u32>().ok()?;
    (tot > 0 && ind <= tot).then_some((ind, tot))
}

/// Strip an inline `[sources:I/T]` tag from a headline once rendered as its own
/// dedicated semantic badge row so the fact is not duplicated noisily.
fn strip_source_tag(label: &str) -> String {
    let Some(start) = label.find("[sources:") else {
        return label.to_owned();
    };
    let Some(rel_end) = label[start..].find(']') else {
        return label.to_owned();
    };
    let end = start + rel_end + 1;
    let mut out = String::with_capacity(label.len());
    out.push_str(label[..start].trim_end());
    let tail = label[end..].trim_start();
    if !tail.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(tail);
    }
    out
}

/// Classify DeepThink falsification verdicts and scratchpad snapshot statuses
/// into explicit M3E visual chip tokens while keeping legacy tool statuses
/// untouched.
fn deepthink_chip_spec(
    kind: DeepThinkCardKind,
    status: Option<&str>,
    glyph: GlyphTier,
    theme: &Theme,
) -> Option<(&'static str, String, Color, Color, Outcome)> {
    let raw = status?.trim();
    let upper = raw.to_ascii_uppercase();
    match kind {
        DeepThinkCardKind::FalsificationProbe => match upper.as_str() {
            "PASS" | "PASSED" | "VERIFIED" | "CONFIRMED" | "SURVIVED" => Some((
                match glyph {
                    GlyphTier::UnicodeSafe => "✓",
                    GlyphTier::Ascii => "+",
                },
                "PASS".to_owned(),
                theme.success,
                theme.ok_soft,
                Outcome::Ok,
            )),
            "FALSIFIED" | "REFUTED" | "DEAD" | "KILLED" | "FAILED" => Some((
                match glyph {
                    GlyphTier::UnicodeSafe => "✕",
                    GlyphTier::Ascii => "x",
                },
                "FALSIFIED".to_owned(),
                theme.error,
                theme.danger_soft,
                Outcome::Failed,
            )),
            "IN_DOUBT" | "IN DOUBT" | "INCONCLUSIVE" | "UNCERTAIN" | "PENDING" => Some((
                "?",
                "IN_DOUBT".to_owned(),
                theme.warning,
                theme.warn_soft,
                Outcome::Uncertain,
            )),
            _ => None,
        },
        DeepThinkCardKind::ScratchpadSnapshot => match upper.as_str() {
            "SNAPSHOT" | "CAS" | "RECORDED" | "SAVED" | "SUCCEEDED" | "OK" => Some((
                match glyph {
                    GlyphTier::UnicodeSafe => "◈",
                    GlyphTier::Ascii => "*",
                },
                "SNAPSHOT".to_owned(),
                theme.primary,
                theme.secondary_container,
                Outcome::Ok,
            )),
            _ => None,
        },
    }
}

/// Build the cached card rows without per-frame presentation facts.
pub(crate) fn card_lines(entry: &LedgerEntry, context: &CardContext<'_>) -> Vec<RenderLine> {
    timed_card_lines(entry, context, None, None)
}

/// Render the same card with explicit timing for the current frame. `elapsed`
/// is the honest client-observed duration; `spinner_phase` is the discrete
/// 2 Hz frame (or `None` when motion is frozen, so the running glyph is
/// static). The caller is the clock owner: without a live phase this path
/// never fabricates one.
pub(crate) fn timed_card_lines(
    entry: &LedgerEntry,
    context: &CardContext<'_>,
    elapsed: Option<Duration>,
    spinner_phase: Option<usize>,
) -> Vec<RenderLine> {
    let theme = context.theme;
    let width = context.width.max(1);
    // A daemon note has no tool outcome. Keep genuine unknown receipts visible.
    if entry.id.starts_with("note:") && entry.status.as_deref() == Some("note") {
        let bg = Some(theme.surface_container_low);
        return crate::markdown::wrap_prose_text(&entry.raw_text, width, false)
            .into_iter()
            .map(|text| RenderLine {
                spans: vec![span(text, theme.on_surface_variant, bg, false)],
                is_user: false,
                bg,
            })
            .collect();
    }
    let dt_kind = detect_deepthink_card(entry);
    let surface = match dt_kind {
        Some(DeepThinkCardKind::ScratchpadSnapshot) => theme.surface_container,
        _ => theme.surface_container_low,
    };
    let bg = Some(surface);
    let dt_chip = dt_kind
        .and_then(|kind| deepthink_chip_spec(kind, entry.status.as_deref(), context.glyph, theme));
    let outcome = dt_chip
        .as_ref()
        .map(|(_, _, _, _, mapped)| *mapped)
        .unwrap_or_else(|| classify_status(entry.status.as_deref()));
    let mut lines = Vec::new();
    let push = |lines: &mut Vec<RenderLine>, spans: Vec<StyledSpan>, row_bg: Color| {
        lines.push(RenderLine {
            spans: padded(spans, width, theme.on_surface, Some(row_bg)),
            is_user: false,
            bg: Some(row_bg),
        });
    };

    // ── Headline: intent label + status chip ───────────────────────────────
    let raw_status = status_word(entry.status.as_deref());
    let separator = structural_glyph(context.glyph, '·', '|');
    let (chip_glyph, chip_word, tone, chip_bg) = if let Some((g, w, fg, cbg, _)) = dt_chip {
        (g, w, fg, cbg)
    } else {
        let tone = outcome.tone(theme);
        // §6.2: the chip fill comes from the pre-derived soft role for its
        // outcome family — validated at load — instead of a per-frame tone_mix
        // synthesis. Running uses the pre-derived `running_chip` role (the legacy
        // `tone_mix(primary, surface, 22)` resolved once at theme load, M3 rank 9
        // cleanup honoring the blueprint's "no per-frame tone_mix" rule); it is
        // byte-identical to the runtime mix it replaces.
        let chip_bg = match outcome {
            Outcome::Ok => theme.ok_soft,
            Outcome::Failed => theme.danger_soft,
            Outcome::Refused | Outcome::Stopped | Outcome::Timeout | Outcome::Uncertain => {
                theme.warn_soft
            }
            Outcome::Running => theme.running_chip,
        };
        let chip_word = match outcome {
            // §7.3: a refusal says the word `refused`; the daemon's own word
            // stays beside it so no refusal fact is lost on the card. The
            // daemon word is bounded so the family prefix cannot push the chip
            // past the width the raw 40-char status already fit.
            Outcome::Refused if raw_status.eq_ignore_ascii_case("refused") => "refused".to_owned(),
            Outcome::Refused => format!(
                "refused {separator} {}",
                raw_status.chars().take(30).collect::<String>()
            ),
            _ => raw_status,
        };
        (outcome.glyph(context.glyph), chip_word, tone, chip_bg)
    };
    // Keep at least a readable intent column whenever the card allows it:
    // the label wraps (so no fact is lost), but a one-cell column is
    // unreadable. Only a chip that would otherwise disappear is trimmed.
    let chip_budget = width.saturating_sub(8).max(1);
    // The live spinner replaces the static running glyph only while a real
    // frame phase is supplied. Deterministic / reduced-motion paths pass
    // `None`, so the glyph stays frozen. ASCII tier uses `*` (the spinner
    // glyph degrades), and the word still carries the fact.
    let animated_glyph = spinner_phase
        .filter(|_| outcome == Outcome::Running)
        .map(|phase| crate::surface::spinner_glyph(context.glyph, phase).to_string());
    let chip_glyph = animated_glyph.as_deref().unwrap_or(chip_glyph);
    let mut chip_word = chip_word;
    if let Some(elapsed) = elapsed {
        let suffix = format!(
            "{separator} {}",
            crate::tool_grouping::elapsed_text(elapsed)
        );
        // Keep the outcome readable and omit the entire duration if it would
        // crowd out the intent label the row exists to show.
        let labelled_width = chip_glyph.width() + chip_word.width() + suffix.width() + 3;
        if labelled_width <= chip_budget {
            chip_word.push(' ');
            chip_word.push_str(&suffix);
        }
    }
    let chip_text = fit_chip(chip_glyph, &chip_word, chip_budget, context.glyph);
    let chip_width = chip_text.width();
    let chip = vec![span(chip_text, tone, Some(chip_bg), true)];
    let source_ratio = entry
        .label
        .as_deref()
        .and_then(parse_source_independence_badge)
        .or_else(|| parse_source_independence_badge(&entry.raw_text));
    let label = entry
        .label
        .as_deref()
        .map(|label| strip_source_tag(label).trim().to_owned())
        .filter(|label| !label.is_empty());
    let (label_text, label_fg, label_bold) = match (&label, dt_kind) {
        (Some(label), Some(DeepThinkCardKind::ScratchpadSnapshot)) => (
            format!("scratchpad {separator} {label}"),
            theme.on_surface,
            true,
        ),
        (Some(label), Some(DeepThinkCardKind::FalsificationProbe)) => (
            format!("falsify {separator} {label}"),
            theme.on_surface,
            true,
        ),
        (Some(label), None) => (
            crate::tool_grouping::headline(label, context.glyph),
            theme.on_surface,
            true,
        ),
        (None, Some(DeepThinkCardKind::ScratchpadSnapshot)) => (
            "scratchpad snapshot".to_owned(),
            theme.on_surface_variant,
            false,
        ),
        (None, Some(DeepThinkCardKind::FalsificationProbe)) => (
            "falsification probe".to_owned(),
            theme.on_surface_variant,
            false,
        ),
        (None, None) => (
            kind_word(context.marker).to_owned(),
            theme.on_surface_variant,
            false,
        ),
    };
    // Commands are wrapped, never truncated (§7.1): the first row shares
    // space with the chip, continuation rows use the full width.
    let first_budget = width.saturating_sub(chip_width + 1).max(1);
    let normalized_label = crate::markdown::sanitize_text(&label_text).replace('\n', " ");
    let first_row = wrap_words(&normalized_label, first_budget)
        .into_iter()
        .next()
        .unwrap_or_default();
    let rest_text = normalized_label
        .strip_prefix(&first_row)
        .unwrap_or("")
        .trim();
    let rest: Vec<String> = if rest_text.is_empty() {
        Vec::new()
    } else {
        wrap_words(rest_text, width)
    };
    let first = first_row;
    // §7.3 / M3 Expressive rank 4 (closes D9): a cancelled card strikes its
    // intent with a REAL strikethrough (the status word already carries the
    // fact without color) and never wears success language.
    let struck = outcome == Outcome::Stopped;
    let mut intent = span(first, label_fg, bg, label_bold);
    intent.strike = struck;
    lines.push(RenderLine {
        spans: split_row(
            vec![intent],
            chip,
            width,
            (theme.on_surface, bg),
            context.glyph,
        ),
        is_user: false,
        bg,
    });
    for row in rest {
        let mut intent = span(row, label_fg, bg, label_bold);
        intent.strike = struck;
        push(&mut lines, vec![intent], surface);
    }

    // ── Source-Independence Badge (MinHash ACS-SIS) ───────────────────────
    if let Some((independent, total)) = source_ratio {
        let echo_warning = total > 1 && independent.saturating_mul(2) < total;
        let (badge_glyph, badge_fg, badge_bg, note) = if echo_warning {
            ("!", theme.warning, theme.warn_soft, "echoes filtered")
        } else {
            (
                match context.glyph {
                    GlyphTier::UnicodeSafe => "◈",
                    GlyphTier::Ascii => "*",
                },
                theme.primary,
                theme.secondary_container,
                "independent",
            )
        };
        let badge_text = format!("  {badge_glyph} sources {independent}/{total} {note}");
        for row in wrap_words(&badge_text, width) {
            push(
                &mut lines,
                vec![span(row, badge_fg, Some(badge_bg), false)],
                badge_bg,
            );
        }
    }

    // ── Body: the result text, when it is not just the label ───────────────
    let body = entry.raw_text.as_str();
    let body_is_label = label.as_deref().is_some_and(|label| label == body.trim());
    let has_body = !body.trim().is_empty() && !body_is_label;
    let body_lines = if has_body {
        body.lines().count().max(1)
    } else {
        0
    };
    let body_fg = if outcome == Outcome::Ok {
        theme.on_surface_variant
    } else {
        theme.on_surface
    };
    if context.expanded && has_body {
        if outcome == Outcome::Failed {
            // §6.2: a failed card's body is the failure surface — the
            // danger-soft wash behind the failure tail so it reads as a
            // band, not just a tinted chip. The ink stays on-surface; the
            // wash carries the fact.
            let wash = Some(theme.danger_soft);
            let width_inside = width.saturating_sub(2).max(1);
            // An error message is prose; the output of a tool is not.
            let rows = if context.marker == '!' {
                crate::markdown::wrap_prose_text(body, width_inside, false)
            } else {
                wrap_cells(body, width_inside)
            };
            for row in rows {
                lines.push(RenderLine {
                    spans: padded(
                        vec![
                            span("  ", theme.on_surface, wash, false),
                            span(row, theme.on_surface, wash, false),
                        ],
                        width,
                        theme.on_surface,
                        wash,
                    ),
                    is_user: false,
                    bg: wash,
                });
            }
        } else {
            for row in wrap_cells(body, width.saturating_sub(2).max(1)) {
                push(
                    &mut lines,
                    vec![
                        span("  ", body_fg, bg, false),
                        span(row, body_fg, bg, false),
                    ],
                    surface,
                );
            }
        }
    }
    if let Some(omitted) = entry.output_omitted_chars {
        let ellipsis = match context.glyph {
            GlyphTier::Ascii => "...",
            GlyphTier::UnicodeSafe => "…",
        };
        // Narrow cards wrap this fact instead of clipping it: that the
        // output was bounded, and by how much, is never lost.
        for row in wrap_words(
            &format!("  {ellipsis} [{omitted} chars omitted; full output unavailable]"),
            width,
        ) {
            push(
                &mut lines,
                vec![span(row, theme.on_surface_variant, bg, false)],
                surface,
            );
        }
    }

    // ── Diff: parsed hunks, or file headers only when folded ───────────────
    if let Some(diff) = entry.diff.as_deref().filter(|diff| !diff.is_empty()) {
        let parsed = parse_unified_diff(diff);
        if !parsed.is_empty() {
            let rows = diff_rows(
                &parsed,
                DiffOptions {
                    width,
                    glyph: context.glyph,
                    surface,
                    file_headers: true,
                    bodies: context.expanded,
                    max_rows: None,
                },
                theme,
            );
            for row in rows {
                let row_bg = row.bg.unwrap_or(surface);
                push(&mut lines, row.spans, row_bg);
            }
        }
    }

    // ── Meta: folded count and receipt, each printed once ──────────────────
    // A narrow card wraps its facts rather than dropping them: the durable
    // receipt, the folded count, and the expand hint are each true, and
    // losing one silently would misstate what the card shows.
    let folded = !context.expanded && (has_body || entry.diff.is_some());
    let mut meta: Vec<String> = Vec::new();
    if !context.expanded && has_body {
        meta.push(if body_lines == 1 {
            "1 line folded".to_owned()
        } else {
            format!("{body_lines} lines folded")
        });
    }
    // The exact name helps a diagnosis. It belongs to the open card.
    if let Some(tool) = label
        .as_deref()
        .map(|label| crate::tool_grouping::tool_and_target(label).0)
        .filter(|tool| !crate::tool_grouping::tool_word(tool).eq_ignore_ascii_case(tool))
        .filter(|_| context.expanded && has_body)
    {
        meta.push(format!("tool {tool}"));
    }
    if let Some(receipt) = entry.receipt_id.as_deref() {
        meta.push(format!("receipt {receipt}"));
    }
    if folded {
        meta.push("Ctrl-E expands".to_owned());
    }
    let meta_separator = format!(" {} ", structural_glyph(context.glyph, '·', '|'));
    let meta_text = format!("  {}", meta.join(&meta_separator));
    // §7.3: the outcome statement rides on its own row so a narrow card can
    // never clip the receipt or the folded facts out of existence. An
    // uncertain outcome always names the inspection path; a timeout names
    // the next action instead of wearing a generic failure face. Both are
    // wrapped, never clipped, so the path or action survives narrow cards.
    let dash = structural_glyph(context.glyph, '—', '-');
    let statement = match outcome {
        Outcome::Uncertain if dt_kind == Some(DeepThinkCardKind::FalsificationProbe) => Some(
            format!("probe inconclusive {dash} claim remains unverified"),
        ),
        Outcome::Uncertain => Some(format!("outcome unknown {dash} inspect daemon/session")),
        Outcome::Timeout
            if entry.status.as_deref() == Some(crate::tool_grouping::UNCERTAIN_TIMEOUT) =>
        {
            Some(format!(
                "timed out, outcome unknown {dash} verify the effect before retrying"
            ))
        }
        Outcome::Timeout => Some(format!(
            "timed out {dash} verify the effect before retrying"
        )),
        _ => None,
    };
    if let Some(statement) = statement {
        for row in wrap_words(&format!("  {statement}"), width) {
            push(
                &mut lines,
                vec![span(row, theme.on_surface_variant, bg, false)],
                surface,
            );
        }
    }
    if !meta.is_empty() {
        // Word-boundary wrapping keeps a long receipt intact and reachable
        // instead of ellipsizing it off the row.
        let rows = if meta_text.width() <= width {
            vec![meta_text]
        } else {
            wrap_words(&meta_text, width)
        };
        for row in rows {
            push(
                &mut lines,
                vec![span(row, theme.on_surface_variant, bg, false)],
                surface,
            );
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_view::tone_mix;
    use crate::state::EntryKind;

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn entry(label: Option<&str>, body: &str, status: Option<&str>) -> LedgerEntry {
        LedgerEntry {
            id: "activity:x".into(),
            raw_text: body.into(),
            label: label.map(str::to_owned),
            kind: EntryKind::Activity { marker: '$' },
            status: status.map(str::to_owned),
            receipt_id: None,
            diff: None,
            diff_additions: None,
            diff_deletions: None,
            output_omitted_chars: None,
        }
    }

    fn text(lines: &[RenderLine]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.text.as_str()).collect())
            .collect()
    }

    fn render(entry: &LedgerEntry, width: usize, glyph: GlyphTier, expanded: bool) -> Vec<String> {
        let theme = theme();
        text(&card_lines(
            entry,
            &CardContext {
                theme: &theme,
                glyph,
                width,
                marker: '$',
                expanded,
            },
        ))
    }

    #[test]
    fn a_daemon_note_has_no_tool_outcome() {
        let mut note = entry(
            None,
            "You can stop automatic retries at any time.",
            Some("note"),
        );
        let unknown = render(&note, 60, GlyphTier::Ascii, true).join(" ");
        assert!(unknown.contains("outcome unknown"));
        note.id = "note:slow-service:t".into();
        let lines = render(&note, 24, GlyphTier::Ascii, false);
        assert_eq!(lines.join(" "), note.raw_text);
    }

    #[test]
    fn every_outcome_family_has_a_word_and_a_distinct_glyph() {
        let cases = [
            ("running", "◌ running", "o running"),
            ("succeeded", "✓ succeeded", "+ succeeded"),
            ("failed", "✕ failed", "x failed"),
            ("denied", "⊘ refused · denied", "- refused | denied"),
            ("rejected", "⊘ refused · rejected", "- refused | rejected"),
            ("refused", "⊘ refused", "- refused"),
            ("aborted", "⊘ aborted", "- aborted"),
            ("not executed", "⊘ not executed", "- not executed"),
            ("timeout", "⌛ timeout", "t timeout"),
            ("timed_out", "⌛ timed_out", "t timed_out"),
            ("slate", "✓ slate", "+ slate"),
            ("uncertain", "! uncertain", "! uncertain"),
            ("future_status", "! future_status", "! future_status"),
        ];
        for (status, unicode, ascii) in cases {
            let card = entry(Some("exec ls"), "exec ls", Some(status));
            let row = &render(&card, 60, GlyphTier::UnicodeSafe, true)[0];
            assert!(row.trim_end().ends_with(unicode), "{status}: {row:?}");
            let row = &render(&card, 60, GlyphTier::Ascii, true)[0];
            assert!(row.trim_end().ends_with(ascii), "{status}: {row:?}");
        }
        let missing = entry(Some("exec ls"), "exec ls", None);
        assert!(render(&missing, 60, GlyphTier::Ascii, true)[0].contains("! outcome unknown"));
        assert_eq!(classify_status(Some("deny")), Outcome::Refused);
        assert_eq!(classify_status(Some("timeout")), Outcome::Timeout);
        assert_eq!(classify_status(Some("timed_out")), Outcome::Timeout);
        assert_eq!(classify_status(Some("rejected")), Outcome::Refused);
        assert_eq!(classify_status(Some("slate")), Outcome::Ok);
        assert_eq!(classify_status(Some("")), Outcome::Uncertain);
    }

    #[test]
    fn refusals_are_explicit_refused_and_never_red_failures() {
        let theme = theme();
        for status in ["denied", "refused", "deny", "rejected"] {
            let card = entry(
                Some("edit src/lib.rs"),
                "the operator refused this write",
                Some(status),
            );
            let context = CardContext {
                theme: &theme,
                glyph: GlyphTier::UnicodeSafe,
                width: 60,
                marker: '<',
                expanded: true,
            };
            let lines = card_lines(&card, &context);
            let chip = lines[0]
                .spans
                .iter()
                .find(|span| span.text.contains("refused"))
                .unwrap_or_else(|| panic!("{status}: no refused chip in {:?}", text(&lines)));
            assert!(chip.text.contains('⊘'), "{status}: {chip:?}");
            assert!(!chip.text.contains('✕'), "{status}: {chip:?}");
            assert_ne!(
                chip.fg, theme.error,
                "{status}: refusal painted as a red failure"
            );
            if status != "refused" {
                assert!(
                    chip.text.contains(status),
                    "{status}: daemon refusal word lost: {chip:?}"
                );
            }
            assert!(
                chip.text.width() <= 50,
                "{status}: refusal chip unbounded: {chip:?}"
            );
            let ascii = render(&card, 60, GlyphTier::Ascii, true).join("\n");
            assert!(ascii.contains("- refused"), "{status}: {ascii}");
        }
    }

    #[test]
    fn cancelled_intent_is_struck_without_success_language() {
        let theme = theme();
        for status in [
            "cancelled",
            "canceled",
            "aborted",
            "interrupted",
            "not executed",
            "not_executed",
        ] {
            let card = entry(
                Some("exec cargo publish"),
                "stopped before any effect",
                Some(status),
            );
            let context = CardContext {
                theme: &theme,
                glyph: GlyphTier::UnicodeSafe,
                width: 60,
                marker: '$',
                expanded: true,
            };
            let lines = card_lines(&card, &context);
            let label = lines[0]
                .spans
                .iter()
                .find(|span| span.text.contains("Command · cargo publish"))
                .unwrap_or_else(|| panic!("{status}: intent label missing in {:?}", text(&lines)));
            assert!(label.strike, "{status}: cancelled intent must be struck");
            assert!(
                !label.italic,
                "{status}: cancelled intent uses real strikethrough, not italic"
            );
            let all: String = lines
                .iter()
                .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
                .collect();
            assert!(all.contains(status), "{status}: word lost: {all:?}");
            assert!(
                !all.contains('✓') && !all.contains('+'),
                "{status}: success language on a cancelled card: {all:?}"
            );
            assert_ne!(
                classify_status(Some(status)),
                Outcome::Ok,
                "{status}: cancelled classified as success"
            );
        }
    }

    #[test]
    fn timeout_is_not_a_generic_failure_and_names_the_next_action() {
        let theme = theme();
        for status in ["timeout", "timed_out", "timed out"] {
            let card = entry(
                Some("exec slow deploy"),
                "partial output captured",
                Some(status),
            );
            let context = CardContext {
                theme: &theme,
                glyph: GlyphTier::UnicodeSafe,
                width: 60,
                marker: '$',
                expanded: true,
            };
            let lines = card_lines(&card, &context);
            let chip = lines[0]
                .spans
                .iter()
                .find(|span| span.text.contains(status))
                .unwrap_or_else(|| panic!("{status}: timeout chip missing in {:?}", text(&lines)));
            assert!(!chip.text.contains('✕'), "{status}: {chip:?}");
            assert_ne!(
                chip.fg, theme.error,
                "{status}: timeout painted as a red failure"
            );
            let all: String = lines
                .iter()
                .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
                .collect();
            assert!(
                all.contains("verify the effect before retrying"),
                "{status}: no next action: {all:?}"
            );
            let ascii = render(&card, 60, GlyphTier::Ascii, true).join("\n");
            assert!(
                ascii.contains("verify the effect before retrying"),
                "{status}: {ascii}"
            );
            assert!(
                !ascii.contains(&format!("x {status}")),
                "{status}: failure glyph in ascii: {ascii}"
            );
        }
    }

    #[test]
    fn failed_cards_paint_the_failure_tail_on_the_danger_wash() {
        let theme = theme();
        let card = entry(
            Some("exec deploy"),
            "connection reset while uploading",
            Some("failed"),
        );
        let context = CardContext {
            theme: &theme,
            glyph: GlyphTier::UnicodeSafe,
            width: 60,
            marker: '$',
            expanded: true,
        };
        let lines = card_lines(&card, &context);
        let body = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.text.contains("connection reset"))
            .expect("failure tail row");
        assert_eq!(body.fg, theme.on_surface);
        assert_eq!(body.bg, Some(theme.danger_soft));
        let band = lines
            .iter()
            .find(|line| {
                line.spans
                    .iter()
                    .any(|span| span.text.contains("connection reset"))
            })
            .expect("failure band row");
        assert_eq!(band.bg, Some(theme.danger_soft));
        // Every other outcome keeps the plain card chrome with its own ink.
        let ok_card = entry(Some("exec deploy"), "uploaded cleanly", Some("succeeded"));
        let ok_lines = card_lines(&ok_card, &context);
        let ok_body = ok_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.text.contains("uploaded cleanly"))
            .expect("success body row");
        assert_eq!(ok_body.bg, Some(theme.surface_container_low));
        assert_eq!(ok_body.fg, theme.on_surface_variant);
    }

    /// §6.2: the outcome chip fill comes from the pre-derived soft role for
    /// its family instead of a runtime tone_mix synthesis; running rows,
    /// which have no soft role, keep the state-layer mix.
    #[test]
    fn outcome_chips_fill_from_the_pre_derived_soft_role_of_their_family() {
        let theme = theme();
        let chip_bg = |status: Option<&str>| -> Option<Color> {
            let card = entry(Some("exec deploy"), "deploy body", status);
            let context = CardContext {
                theme: &theme,
                glyph: GlyphTier::UnicodeSafe,
                width: 60,
                marker: '$',
                expanded: true,
            };
            let word = status.map(|status| {
                if status == "refused" || status == "denied" {
                    "refused".to_owned()
                } else {
                    status.to_owned()
                }
            });
            card_lines(&card, &context)[0]
                .spans
                .iter()
                .find(|span| word.as_deref().is_some_and(|word| span.text.contains(word)))
                .unwrap_or_else(|| panic!("{status:?}: chip span missing"))
                .bg
        };
        assert_eq!(chip_bg(Some("succeeded")), Some(theme.ok_soft));
        assert_eq!(chip_bg(Some("failed")), Some(theme.danger_soft));
        for status in ["denied", "refused", "timeout", "cancelled", "uncertain"] {
            assert_eq!(
                chip_bg(Some(status)),
                Some(theme.warn_soft),
                "{status}: warning-family chip must sit on warn_soft"
            );
        }
        let running_mix = tone_mix(theme.primary, theme.surface_container_low, 22);
        assert_eq!(chip_bg(Some("running")), Some(running_mix));
    }

    /// §6.1: a quiet success with no inspectable content stays one marker
    /// row — no body, no diff, no folded-facts meta, never a filled band.
    #[test]
    fn quiet_success_without_inspectable_content_is_a_single_row() {
        for (label, body) in [(Some("read a.rs"), "read a.rs"), (None, "")] {
            let card = entry(label, body, Some("succeeded"));
            let context = CardContext {
                theme: &theme(),
                glyph: GlyphTier::UnicodeSafe,
                width: 60,
                marker: '>',
                expanded: false,
            };
            let lines = card_lines(&card, &context);
            let rendered = text(&lines);
            assert_eq!(lines.len(), 1, "{label:?}: {rendered:?}");
            assert!(
                lines[0].spans.iter().any(|span| span.text.contains('✓')),
                "{label:?}: outcome word missing: {rendered:?}"
            );
        }
    }

    #[test]
    fn uncertain_outcomes_never_succeed_and_point_at_the_daemon() {
        let theme = theme();
        let statuses = [
            None,
            Some(""),
            Some("uncertain"),
            Some("inconclusive"),
            Some("unknown outcome"),
            Some("future_status"),
        ];
        for status in statuses {
            let card = entry(
                Some("fetch https://example.invalid"),
                "connection dropped mid-request",
                status,
            );
            let context = CardContext {
                theme: &theme,
                glyph: GlyphTier::UnicodeSafe,
                width: 60,
                marker: '>',
                expanded: true,
            };
            let lines = card_lines(&card, &context);
            let all: String = lines
                .iter()
                .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
                .collect();
            assert!(
                all.contains("inspect daemon/session"),
                "{status:?}: no inspection path: {all:?}"
            );
            assert!(
                !all.contains('✓') && !all.contains('+'),
                "{status:?}: success language on an uncertain card: {all:?}"
            );
            assert_eq!(classify_status(status), Outcome::Uncertain, "{status:?}");
            let chip = lines[0]
                .spans
                .iter()
                .find(|span| span.text.contains('!'))
                .unwrap_or_else(|| panic!("{status:?}: uncertain chip missing"));
            assert_ne!(chip.fg, theme.success, "{status:?}: {chip:?}");
        }
        let ascii = render(
            &entry(Some("fetch x"), "dropped", None),
            60,
            GlyphTier::Ascii,
            true,
        )
        .join("\n");
        assert!(
            ascii.contains("outcome unknown - inspect daemon/session"),
            "{ascii}"
        );
    }

    #[test]
    fn slate_and_cached_reads_are_success_family() {
        let theme = theme();
        for status in ["slate", "cached", "benign_no_match", "dry_run"] {
            assert_eq!(classify_status(Some(status)), Outcome::Ok, "{status}");
            let card = entry(Some("read src/lib.rs"), "file contents", Some(status));
            let context = CardContext {
                theme: &theme,
                glyph: GlyphTier::UnicodeSafe,
                width: 60,
                marker: '>',
                expanded: true,
            };
            let lines = card_lines(&card, &context);
            let chip = lines[0]
                .spans
                .iter()
                .find(|span| span.text.contains(status))
                .unwrap_or_else(|| panic!("{status}: chip missing in {:?}", text(&lines)));
            assert!(chip.text.contains('✓'), "{status}: {chip:?}");
            assert_eq!(chip.fg, theme.success, "{status}: {chip:?}");
            let body = lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .find(|span| span.text.contains("file contents"))
                .expect("body");
            assert_eq!(
                body.fg, theme.on_surface_variant,
                "{status}: success ink must recede"
            );
        }
    }

    /// A real unpaired-result card: uncertain status, receipt, folded body,
    /// and omission note share a 72-cell card. The §7.3 statement must ride
    /// on its own row so clipping can never eat the receipt fact.
    #[test]
    fn uncertain_statement_never_clips_the_receipt_or_folded_facts() {
        let theme = theme();
        let mut card = entry(
            None,
            &format!("unpaired result for preview-orphan: {}", "q".repeat(4096)),
            Some("outcome unknown"),
        );
        card.receipt_id = Some("receipt-preview-orphan".into());
        let context = CardContext {
            theme: &theme,
            glyph: GlyphTier::UnicodeSafe,
            width: 72,
            marker: '!',
            expanded: false,
        };
        let lines = card_lines(&card, &context);
        let rows = text(&lines);
        let statement_row = rows
            .iter()
            .find(|row| row.contains("inspect daemon/session"))
            .expect("inspection statement row");
        assert!(
            statement_row.trim_end().ends_with("daemon/session"),
            "statement itself was clipped: {statement_row:?}"
        );
        let facts_row = rows
            .iter()
            .find(|row| row.contains("receipt-preview-orphan"))
            .expect("receipt row");
        assert!(
            facts_row.contains("receipt receipt-preview-orphan"),
            "receipt was clipped: {facts_row:?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("1 line folded")),
            "{rows:?}"
        );
    }

    #[test]
    fn long_commands_wrap_instead_of_truncating_and_the_chip_stays_on_row_one() {
        let command = format!("exec cargo test {}", "--flag ".repeat(12));
        let card = entry(Some(&command), &command, Some("running"));
        let rows = render(&card, 40, GlyphTier::Ascii, true);
        assert!(rows[0].trim_end().ends_with("o running"), "{rows:#?}");
        let joined: String = rows
            .iter()
            .map(|r| r.trim_end())
            .collect::<Vec<_>>()
            .join("");
        assert!(joined.contains("--flag --flag"), "{rows:#?}");
        assert_eq!(joined.matches("--flag").count(), 12, "{rows:#?}");
        assert!(rows.iter().all(|row| row.width() == 40), "{rows:#?}");
    }

    #[test]
    fn rows_without_a_label_use_a_quiet_kind_word_not_the_body() {
        let card = entry(None, "secret body", Some("succeeded"));
        let rows = render(&card, 60, GlyphTier::Ascii, false);
        assert!(rows[0].starts_with("command"), "{rows:#?}");
        assert!(!rows.join("\n").contains("secret body"));
        assert!(rows.join("\n").contains("1 line folded | Ctrl-E expands"));
        let unicode = render(&card, 60, GlyphTier::UnicodeSafe, false);
        assert!(unicode
            .join("\n")
            .contains("1 line folded · Ctrl-E expands"));
    }

    #[test]
    fn omitted_output_is_stated_and_ascii_cards_stay_ascii() {
        let mut card = entry(Some("exec make"), "partial output", Some("failed"));
        card.output_omitted_chars = Some(42);
        card.receipt_id = Some("rc-1".into());
        let rows = render(&card, 60, GlyphTier::Ascii, true).join("\n");
        assert!(
            rows.contains("... [42 chars omitted; full output unavailable]"),
            "{rows}"
        );
        assert!(rows.contains("receipt rc-1"), "{rows}");
        assert!(rows.is_ascii(), "{rows}");
    }

    /// A status word wider than the card must not make `split_row` drop the
    /// chip — the glyph and a visibly truncated daemon word always survive.
    #[test]
    fn an_oversized_status_word_keeps_the_chip_and_marks_it_truncated() {
        let card = entry(
            Some("exec deploy now"),
            "exec deploy now",
            Some("pending_remote_confirmation_from_daemon"),
        );
        let unicode = render(&card, 32, GlyphTier::UnicodeSafe, true);
        assert!(
            unicode[0].contains('!') && unicode[0].contains('…'),
            "{unicode:#?}"
        );
        let ascii = render(&card, 32, GlyphTier::Ascii, true);
        assert!(
            ascii[0].contains('!') && ascii[0].contains("..."),
            "{ascii:#?}"
        );
        for row in &ascii {
            assert!(row.width() <= 32, "{ascii:#?}");
        }
        assert!(ascii.join("\n").contains("deploy"), "{ascii:#?}");
    }

    #[test]
    fn narrow_meta_rows_preserve_the_full_receipt_and_folded_facts() {
        let mut card = entry(Some("exec make"), "one\ntwo", Some("succeeded"));
        let receipt = "r".repeat(96);
        card.receipt_id = Some(receipt.clone());
        let rows = render(&card, 26, GlyphTier::Ascii, false);
        let joined = rows
            .iter()
            .map(|row| row.trim())
            .collect::<Vec<_>>()
            .join("");
        assert!(joined.contains(&receipt), "{rows:#?}");
        assert!(joined.contains("2 lines folded"), "{rows:#?}");
        assert!(joined.contains("Ctrl-E expands"), "{rows:#?}");
        assert!(rows.iter().all(|row| row.width() <= 26));
    }

    /// The inspection path and the omission note wrap on narrow cards
    /// instead of being clipped out of existence.
    #[test]
    fn narrow_cards_wrap_the_inspection_path_and_the_omission_note() {
        let mut card = entry(
            Some("fetch https://example.invalid"),
            "connection dropped",
            Some("uncertain"),
        );
        card.output_omitted_chars = Some(9000);
        let ascii = render(&card, 32, GlyphTier::Ascii, true);
        let joined = ascii.join("\n");
        assert!(joined.contains("daemon/session"), "{ascii:#?}");
        assert!(joined.contains("inspect"), "{ascii:#?}");
        assert!(joined.contains("9000 chars omitted"), "{ascii:#?}");
        assert!(joined.contains("unavailable]"), "{ascii:#?}");
        for row in &ascii {
            assert!(row.width() <= 32, "{ascii:#?}");
        }
    }

    #[test]
    fn an_error_message_breaks_between_words_and_tool_output_does_not() {
        let body = "Too many requests. Wait a little before continuing here. (rate_limit_exceeded)";
        let mut card = entry(None, body, Some("failed"));
        card.kind = EntryKind::Activity { marker: '!' };
        let theme = theme();
        let rows = |marker| {
            let context = CardContext {
                theme: &theme,
                glyph: GlyphTier::Ascii,
                width: 30,
                marker,
                expanded: true,
            };
            text(&card_lines(&card, &context)).join(" ")
        };
        let prose = rows('!');
        let shown: Vec<_> = prose.split_whitespace().collect();
        for word in body.split(' ') {
            assert!(shown.contains(&word), "{word}: {prose}");
        }
        assert!(!rows('$').split_whitespace().any(|word| word == "little"));
    }
}

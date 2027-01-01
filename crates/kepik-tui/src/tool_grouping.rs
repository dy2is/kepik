//! Quiet tool grouping logic for the TUI transcript.
//!
//! Consecutive successful read-only tool calls collapse into one summary row
//! in quiet and normal verbosity. Chatty mode leaves every card expanded.

use crate::capability::GlyphTier;
use crate::diff_view::clip_cells;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

/// A session-local observation, never a reported daemon runtime.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ToolTiming {
    Live(Instant),
    Settled(Duration),
}

pub(crate) fn elapsed_text(elapsed: Duration) -> String {
    format!("{}s", elapsed.as_secs())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Ok,
    Failed,
    Refused,
    Stopped,
    /// §7.3: a timeout is its own state with a next action — never a generic
    /// red failure, because the effect may or may not have landed.
    Timeout,
    Uncertain,
}

impl Outcome {
    pub(crate) fn glyph(self, glyph: crate::capability::GlyphTier) -> &'static str {
        use crate::capability::GlyphTier;
        match (self, glyph) {
            (Self::Running, GlyphTier::UnicodeSafe) => "◌",
            (Self::Running, GlyphTier::Ascii) => "o",
            (Self::Ok, GlyphTier::UnicodeSafe) => "✓",
            (Self::Ok, GlyphTier::Ascii) => "+",
            (Self::Failed, GlyphTier::UnicodeSafe) => "✕",
            (Self::Failed, GlyphTier::Ascii) => "x",
            (Self::Refused | Self::Stopped, GlyphTier::UnicodeSafe) => "⊘",
            (Self::Refused | Self::Stopped, GlyphTier::Ascii) => "-",
            (Self::Timeout, GlyphTier::UnicodeSafe) => "⌛",
            (Self::Timeout, GlyphTier::Ascii) => "t",
            (Self::Uncertain, _) => "!",
        }
    }

    pub(crate) fn tone(self, theme: &crate::theme::Theme) -> crossterm::style::Color {
        match self {
            Self::Running => theme.primary,
            Self::Ok => theme.success,
            Self::Failed => theme.error,
            Self::Refused | Self::Stopped | Self::Timeout | Self::Uncertain => theme.warning,
        }
    }

    /// M3 Expressive rank 9: the outcome voice STEPPED for the inverse band
    /// (the STOP badge and the turn-completion toast). This is the SINGLE
    /// classifier truth shared with the tool cards: the same `Outcome` that
    /// drives `tone`/`glyph` drives the inverse ink, so the badge and the
    /// cards can never disagree. Ok wears inverse_success; a confirmed
    /// failure wears inverse_error; every refused/stopped/timeout/uncertain
    /// outcome wears inverse_warning — never success, never a false red.
    /// Running is not a terminal stop outcome; it falls back to the neutral
    /// inverse ink (the badge only paints terminal reasons).
    pub(crate) fn inverse_voice(self, theme: &crate::theme::Theme) -> crossterm::style::Color {
        match self {
            Self::Ok => theme.inverse_success,
            Self::Failed => theme.inverse_error,
            Self::Refused | Self::Stopped | Self::Timeout | Self::Uncertain => {
                theme.inverse_warning
            }
            Self::Running => theme.inverse_ink,
        }
    }
}

pub(crate) const UNCERTAIN_TIMEOUT: &str = "timeout (uncertain)";

pub(crate) fn classify_status(status: Option<&str>) -> Outcome {
    let Some(status) = status else {
        return Outcome::Uncertain;
    };
    let status = status.trim();
    let normalized;
    let status = if status.bytes().any(|byte| byte.is_ascii_uppercase()) {
        normalized = status.to_ascii_lowercase();
        normalized.as_str()
    } else {
        status
    };
    match status {
        "running" | "pending" | "queued" | "started" => Outcome::Running,
        // A slate serve is a verified-fresh cached read: a successful
        // observation, not an unknown outcome. Gate decisions read the same
        // way: an allowed approval or a answered ask is a settled Ok.
        "succeeded" | "success" | "complete" | "completed" | "ok" | "done" | "cached"
        | "benign_no_match" | "dry_run" | "slate" | "allow" | "allowed" | "approved"
        | "answered" => Outcome::Ok,
        "failed" | "failure" | "error" => Outcome::Failed,
        // Rejected calls were refused before dispatch: a refusal with a
        // reason, never a red failure (§7.3).
        "denied" | "refused" | "deny" | "rejected" => Outcome::Refused,
        "aborted"
        | "cancelled"
        | "canceled"
        | "not executed"
        | "not_executed"
        | "not_started"
        | "interrupted"
        | "interrupted before receipt" => Outcome::Stopped,
        "timeout" | "timed_out" | "timed out" | UNCERTAIN_TIMEOUT => Outcome::Timeout,
        _ => Outcome::Uncertain,
    }
}

pub(crate) fn tool_noun(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "grep" => "search".into(),
        "glob" => "file search".into(),
        "list_dir" => "list".into(),
        other => other.into(),
    }
}

pub(crate) fn tool_plural(noun: &str, count: usize) -> String {
    if count == 1 {
        return noun.into();
    }
    match noun {
        "search" | "file search" | "fetch" => format!("{noun}es"),
        _ => format!("{noun}s"),
    }
}

/// Whether a call may fold into a quiet group (spec §6.3): the marker kind
/// is authoritative. Any mutation marker — a `$` exec or a `<` write/edit —
/// breaks the group regardless of diff presence, so a write without a diff
/// still returns false for quiet membership. `has_diff` stays in the
/// signature because the projection callers pass it; it no longer decides
/// anything.
pub(crate) fn is_quiet_tool_call(name: &str, _has_diff: bool) -> bool {
    let tool = name.split_ascii_whitespace().next().unwrap_or("");
    match tool.to_ascii_lowercase().as_str() {
        "exec" | "spawn" | "computer" | "proc" | "write" | "edit" => false,
        "read" | "search" | "fetch" | "list" | "list_dir" | "glob" | "grep" => true,
        _ => false,
    }
}

/// Split a display label into its command token and target. Reducer labels
/// preserve the original intent, e.g. `read src/lib.rs`.
pub(crate) fn tool_and_target(label: &str) -> (&str, &str) {
    let label = label.trim();
    match label.find(char::is_whitespace) {
        Some(index) => {
            let (tool, target) = label.split_at(index);
            (tool, target.trim())
        }
        None => (label, ""),
    }
}

/// The words for built-in tools. An external tool keeps its own name.
pub(crate) fn tool_word(tool: &str) -> &str {
    match tool {
        "spawn" => "Sub-agent",
        "wait_agent" => "Wait for reports",
        "send_message" => "Message between agents",
        "mcp_call" => "External tool",
        "mcp_search" => "Search external tools",
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "list" | "list_dir" => "List files",
        "glob" => "Find files",
        "search" | "grep" => "Search",
        "exec" => "Command",
        "proc" => "Background command",
        "fetch" => "Fetch",
        "computer" => "Use the computer",
        "ask" => "Question",
        "update_plan" => "Update plan",
        "load_skill" => "Load skill",
        other => other,
    }
}

/// The headline of a card. The ledger keeps the exact tool name, which also
/// decides grouping.
pub(crate) fn headline(label: &str, glyph: GlyphTier) -> String {
    let (tool, target) = tool_and_target(label);
    let word = tool_word(tool);
    if word.eq_ignore_ascii_case(tool) || target.is_empty() {
        return format!("{word} {target}").trim_end().to_owned();
    }
    let separator = crate::surface::structural_glyph(glyph, '·', '|');
    format!("{word} {separator} {target}")
}

#[cfg(test)]
pub(crate) fn run_summary(entries: &[(&str, &str)]) -> String {
    run_summary_with_glyph(entries, GlyphTier::UnicodeSafe)
}

/// [`run_summary`] at a given glyph tier. The tally separator and the
/// first-target dash degrade to ASCII on an ASCII terminal, so a quiet-run
/// summary never leaks Unicode punctuation into a plain terminal.
pub(crate) fn run_summary_with_glyph(entries: &[(&str, &str)], glyph: GlyphTier) -> String {
    let (tally_separator, target_dash) = match glyph {
        GlyphTier::Ascii => (" | ", " - "),
        GlyphTier::UnicodeSafe => (" · ", " — "),
    };
    if entries.len() == 1 {
        let (name, target) = entries[0];
        let noun = tool_noun(name);
        return if target.trim().is_empty() {
            format!("1 {noun}")
        } else {
            format!("{noun} {}", target.trim())
        };
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut order = Vec::new();
    for (name, _) in entries {
        let noun = tool_noun(name);
        if !counts.contains_key(&noun) {
            order.push(noun.clone());
        }
        *counts.entry(noun).or_default() += 1;
    }
    let tally = order
        .iter()
        .map(|noun| format!("{} {}", counts[noun], tool_plural(noun, counts[noun])))
        .collect::<Vec<_>>()
        .join(tally_separator);
    // §6.3: a mixed run names what it explored first, so "2 reads · 1 search"
    // still says which target the run opened with. A single-kind run keeps
    // its existing summary shape.
    if order.len() > 1 {
        let first_target = entries[0].1.trim();
        if first_target.is_empty() {
            format!("Explored {tally}")
        } else {
            format!("Explored {tally}{target_dash}{first_target}")
        }
    } else {
        format!("Explored {tally}")
    }
}

/// The quiet-run summary row, bounded to `width` cells. The expand hint is
/// the group's only door back to its member cards, so a narrow row elides
/// the summary instead of the hint; below the hint's own minimum the row
/// degrades to a clipped summary. Callers must pass the same width they
/// paint at, so a 40-column terminal never loses the hint off the edge.
#[allow(dead_code)] // Wiring lands in `state.rs` (outside this lane); see LANE-STATUS.md.
pub(crate) fn group_summary_row(
    marker: &str,
    entries: &[(&str, &str)],
    width: usize,
    glyph: GlyphTier,
) -> String {
    let summary = run_summary_with_glyph(entries, glyph);
    let hint = "  [Ctrl-E expand]";
    let head = format!("{marker} ");
    let head_width = head.width();
    let width = width.max(1);
    if width <= head_width {
        return clip_cells(&head, width, glyph);
    }
    let available = width - head_width;
    if summary.width() + hint.width() <= available {
        return format!("{head}{summary}{hint}");
    }
    // Keep the hint while it leaves the summary a legible stub.
    if available > hint.width() + 8 {
        let summary_budget = available - hint.width();
        return format!(
            "{head}{}{hint}",
            clip_cells(&summary, summary_budget, glyph)
        );
    }
    format!("{head}{}", clip_cells(&summary, available, glyph))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::GlyphTier;

    /// §7.2: only known-successful outcomes may join a quiet group. Every
    /// refusal, uncertainty, timeout, cancellation, and failure word must
    /// stay outside the Ok family so the summary row can never wear a
    /// success face over a denied or unknown member.
    #[test]
    fn only_success_family_statuses_may_join_a_quiet_group() {
        for status in [
            "succeeded",
            "success",
            "complete",
            "completed",
            "ok",
            "done",
            "cached",
            "slate",
            "benign_no_match",
            "dry_run",
        ] {
            assert_eq!(classify_status(Some(status)), Outcome::Ok, "{status}");
        }
        for status in [
            "denied",
            "refused",
            "deny",
            "rejected",
            "uncertain",
            "inconclusive",
            "unknown outcome",
            "timeout",
            "timed_out",
            "timed out",
            "failed",
            "failure",
            "error",
            "aborted",
            "cancelled",
            "canceled",
            "interrupted",
            "not executed",
            "not_executed",
            "not_started",
            "running",
            "pending",
            "queued",
        ] {
            assert_ne!(
                classify_status(Some(status)),
                Outcome::Ok,
                "{status} must never join a success group"
            );
        }
        assert_eq!(classify_status(None), Outcome::Uncertain);
        assert_eq!(classify_status(Some("  ")), Outcome::Uncertain);
    }

    /// §7.3: refusal, timeout, failure, cancellation, and uncertainty are
    /// distinct families; none may collapse into another.
    #[test]
    fn refusal_timeout_failure_and_uncertainty_are_distinct_families() {
        assert_eq!(classify_status(Some("denied")), Outcome::Refused);
        assert_eq!(classify_status(Some("rejected")), Outcome::Refused);
        assert_eq!(classify_status(Some("timeout")), Outcome::Timeout);
        assert_eq!(classify_status(Some("timed_out")), Outcome::Timeout);
        assert_eq!(classify_status(Some("failed")), Outcome::Failed);
        assert_eq!(classify_status(Some("cancelled")), Outcome::Stopped);
        assert_eq!(classify_status(Some("uncertain")), Outcome::Uncertain);
        assert_ne!(Outcome::Refused, Outcome::Failed);
        assert_ne!(Outcome::Timeout, Outcome::Failed);
        assert_ne!(Outcome::Timeout, Outcome::Uncertain);
        assert_ne!(Outcome::Stopped, Outcome::Refused);
        assert_ne!(Outcome::Uncertain, Outcome::Ok);
    }

    /// §7.3: the timeout family carries its own marker (never the red
    /// failure glyph) at both glyph tiers.
    #[test]
    fn timeout_has_its_own_marker_and_warning_tone() {
        let theme = crate::theme::Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        let timeout = classify_status(Some("timeout"));
        assert_eq!(timeout.glyph(GlyphTier::UnicodeSafe), "⌛");
        assert_eq!(timeout.glyph(GlyphTier::Ascii), "t");
        assert_eq!(timeout.tone(&theme), Outcome::Uncertain.tone(&theme));
        assert_ne!(timeout.tone(&theme), Outcome::Failed.tone(&theme));
    }

    /// §6.3: a mixed quiet run enumerates its kinds and names the target it
    /// opened with; a single-kind run keeps its existing summary shape.
    #[test]
    fn run_summary_enumerates_kinds_and_names_the_first_target() {
        let mixed = [
            ("read", "src/lib.rs"),
            ("read", "src/main.rs"),
            ("grep", "outcome_honesty"),
        ];
        assert_eq!(
            run_summary(&mixed),
            "Explored 2 reads · 1 search — src/lib.rs"
        );
        // A single-kind run keeps the existing summary shape.
        assert_eq!(
            run_summary(&[("read", "a.rs"), ("read", "b.rs")]),
            "Explored 2 reads"
        );
        assert_eq!(run_summary(&[("fetch", "docs")]), "fetch docs");
        // An empty first target must not paint a dangling dash.
        assert_eq!(
            run_summary(&[("read", "  "), ("grep", "pattern")]),
            "Explored 1 read · 1 search"
        );
        // Two tools with the same word share one count.
        assert_eq!(
            run_summary(&[
                ("grep", "a"),
                ("search", "b"),
                ("glob", "*.rs"),
                ("list_dir", "src")
            ]),
            "Explored 2 searches · 1 file search · 1 list — a"
        );
    }

    #[test]
    fn headlines_use_words_and_leave_external_names_alone() {
        for (label, unicode, ascii) in [
            (
                "exec cargo test",
                "Command · cargo test",
                "Command | cargo test",
            ),
            ("grep needle", "Search · needle", "Search | needle"),
            ("read src/lib.rs", "Read src/lib.rs", "Read src/lib.rs"),
            ("list_dir", "List files", "List files"),
            (
                "my_server__find x",
                "my_server__find x",
                "my_server__find x",
            ),
        ] {
            assert_eq!(headline(label, GlyphTier::UnicodeSafe), unicode);
            assert_eq!(headline(label, GlyphTier::Ascii), ascii);
        }
    }

    /// §6.3: the marker kind is authoritative — any `$` exec or `<`
    /// write/edit breaks a quiet group regardless of whether a diff rode
    /// along, so a write without a diff can never fold into a read run.
    #[test]
    fn mutation_markers_break_quiet_groups_regardless_of_diff_presence() {
        for (label, has_diff) in [
            ("exec ls", false),
            ("exec ls", true),
            ("exec cargo test", false),
            ("spawn worker", true),
            ("proc list", false),
            ("write out.txt", false),
            ("write out.txt", true),
            ("edit src/lib.rs", false),
            ("edit src/lib.rs", true),
        ] {
            assert!(
                !is_quiet_tool_call(label, has_diff),
                "{label} (diff: {has_diff}) must break a quiet group"
            );
        }
        for label in [
            "read a.rs",
            "grep pattern",
            "glob *.rs",
            "fetch url",
            "list dir",
        ] {
            assert!(is_quiet_tool_call(label, false), "{label} stays quiet");
        }
        // The reducer's sweep word is a stopped call, never a success.
        assert_eq!(
            classify_status(Some("interrupted before receipt")),
            Outcome::Stopped
        );
    }

    /// §6.3: a narrow quiet-run row keeps the expand hint — the group's only
    /// door back to its member cards — and elides the summary instead.
    #[test]
    fn group_summary_row_keeps_the_expand_hint_on_narrow_rows() {
        let entries = [
            ("read", "src/lib.rs"),
            ("read", "src/main.rs"),
            ("grep", "outcome_honesty"),
        ];
        let wide = group_summary_row("▸", &entries, 80, GlyphTier::UnicodeSafe);
        assert_eq!(
            wide,
            "▸ Explored 2 reads · 1 search — src/lib.rs  [Ctrl-E expand]"
        );
        let narrow = group_summary_row("▸", &entries, 34, GlyphTier::UnicodeSafe);
        assert!(narrow.ends_with("[Ctrl-E expand]"), "{narrow:?}");
        assert!(narrow.width() <= 34, "{narrow:?}");
        assert!(narrow.contains('…'), "{narrow:?}");
        // Below the hint's own minimum the row degrades to a clipped summary
        // rather than painting past the terminal edge.
        let tiny = group_summary_row(">", &entries, 12, GlyphTier::Ascii);
        assert!(tiny.width() <= 12, "{tiny:?}");
        assert!(tiny.is_ascii(), "{tiny:?}");
    }

    /// ASCII terminals never see Unicode tally punctuation in a run summary.
    #[test]
    fn ascii_run_summaries_use_ascii_punctuation() {
        let entries = [("read", "a.rs"), ("grep", "needle")];
        let ascii = run_summary_with_glyph(&entries, GlyphTier::Ascii);
        assert_eq!(ascii, "Explored 1 read | 1 search - a.rs");
        assert!(ascii.is_ascii(), "{ascii:?}");
        assert_eq!(
            run_summary_with_glyph(&entries, GlyphTier::UnicodeSafe),
            "Explored 1 read · 1 search — a.rs"
        );
        // Single-entry summaries carry no separators at all.
        let single = [("fetch", "docs")];
        assert_eq!(
            run_summary_with_glyph(&single, GlyphTier::Ascii),
            "fetch docs"
        );
    }
}

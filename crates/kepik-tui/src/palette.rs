//! Slash-command palette (M3E tonal island anchored above the composer).
//!
//! Typing `/` as the first character of an empty composer opens a filtered
//! list of the `commands::all_commands()` registry. The palette never edits the
//! registry and never runs commands itself: `Enter` returns the chosen
//! command and `app` submits it through the same path as a typed command,
//! so every safety check (pending gate, view-only, exact-match aliases)
//! still applies. Unsupported commands stay listed, dimmed, with the reason.

use crate::capability::GlyphTier;
use crate::diff_view::clip_cells;
use crate::picker::{island_frame, island_styles, layout_tier, IslandRung};
use crate::surface::{structural_glyph, CellStyle, Rect, Surface};
use crate::theme::Theme;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PaletteEntry {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    /// The reason a command cannot run, shown instead of hiding it.
    pub(crate) unavailable: Option<&'static str>,
}

fn registry() -> Vec<PaletteEntry> {
    crate::commands::all_commands()
        .map(|(name, description)| {
            let unavailable = description
                .strip_prefix("unsupported: ")
                .or_else(|| description.strip_prefix("unsupported"));
            PaletteEntry {
                name,
                description,
                unavailable,
            }
        })
        .collect()
}

/// The palette's visible command names for `query`, in ranked order.
///
/// `query` is the text that follows the leading `/`; an empty query lists the
/// whole registry. This is the exact view the island paints, exposed so the
/// deterministic filtering can be checked without rendering a frame.
pub(crate) fn visible_names(query: &str) -> Vec<&'static str> {
    let mut palette = Palette::new();
    if !palette.sync(&format!("/{query}")) {
        return Vec::new();
    }
    palette.visible_entries().map(|entry| entry.name).collect()
}

/// Ranking mirrors the model picker and help: prefix > substring >
/// subsequence on the name, then a description substring last.
fn rank(entry: &PaletteEntry, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let name = entry.name.trim_start_matches('/').to_ascii_lowercase();
    // A space means the user is choosing a variant (`/theme d`): prefix only.
    if query.contains(' ') {
        return name.starts_with(query).then_some(0);
    }
    if let Some(rank) = crate::help_surface::match_rank(&name, query) {
        return Some(rank);
    }
    // Description matches only for a real word; one or two letters would
    // match nearly every description and stop filtering anything.
    (query.chars().count() >= 3 && entry.description.to_ascii_lowercase().contains(query))
        .then_some(3)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Palette {
    entries: Vec<PaletteEntry>,
    visible: Vec<usize>,
    pub(crate) selected: usize,
    query: String,
}

/// What `app` does after a palette key.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    /// Key consumed; the palette stays open.
    Handled,
    /// Close the palette; the composer keeps its text.
    Close,
    /// Replace the composer text with this (Tab completion).
    Complete(String),
    /// Submit this command as if it had been typed and Enter pressed.
    Run(String),
    /// The selection cannot run; show this notice and stay open.
    Refuse(String),
}

impl Palette {
    pub(crate) fn new() -> Self {
        let mut palette = Self {
            entries: registry(),
            visible: Vec::new(),
            selected: 0,
            query: String::new(),
        };
        palette.recompute();
        palette
    }

    /// Re-filter from the composer text (which starts with `/`). Returns
    /// false when the text no longer belongs to the palette: no leading
    /// slash, or a space after a complete command (arguments).
    pub(crate) fn sync(&mut self, composer: &str) -> bool {
        let Some(query) = composer.strip_prefix('/') else {
            return false;
        };
        if query.eq_ignore_ascii_case(&self.query) {
            return true;
        }
        if query.contains('\n') {
            return false;
        }
        let query = query.to_ascii_lowercase();
        // `/theme d` filters the theme variants; any other space means the
        // user is typing arguments, which the palette does not own.
        if query.contains(' ')
            && !self
                .entries
                .iter()
                .any(|entry| entry.name.trim_start_matches('/').starts_with(&query))
        {
            return false;
        }
        if query != self.query {
            let previous = self.selected_entry().map(|entry| entry.name);
            self.query = query;
            self.recompute();
            self.selected = previous
                .and_then(|name| self.visible_entries().position(|entry| entry.name == name))
                .filter(|_| self.query.is_empty())
                .unwrap_or(0);
        }
        true
    }

    fn recompute(&mut self) {
        let mut ranked: Vec<(u8, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| rank(entry, &self.query).map(|rank| (rank, index)))
            .collect();
        // Stable: equal ranks keep registry order; unavailable sinks below
        // available commands of the same rank.
        ranked.sort_by_key(|(rank, index)| {
            (*rank, self.entries[*index].unavailable.is_some(), *index)
        });
        self.visible = ranked.into_iter().map(|(_, index)| index).collect();
        self.selected = self.selected.min(self.visible.len().saturating_sub(1));
    }

    pub(crate) fn visible_len(&self) -> usize {
        self.visible.len()
    }

    pub(crate) fn visible_entries(&self) -> impl Iterator<Item = &PaletteEntry> {
        self.visible.iter().map(|index| &self.entries[*index])
    }

    pub(crate) fn selected_entry(&self) -> Option<&PaletteEntry> {
        self.visible
            .get(self.selected)
            .map(|index| &self.entries[*index])
    }

    /// Rank 5: disabled (unavailable) rows are never focusable — navigation
    /// skips them while any available entry exists. When EVERY visible entry
    /// is unavailable the cursor stays put (the row paints disabled and Enter
    /// explains the refusal; there is nothing else to focus).
    pub(crate) fn move_up(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let len = self.visible.len();
        let mut next = self.selected;
        for _ in 0..len {
            next = next.checked_sub(1).unwrap_or(len - 1);
            if self.entries[self.visible[next]].unavailable.is_none() {
                break;
            }
        }
        self.selected = next;
    }

    pub(crate) fn move_down(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let len = self.visible.len();
        let mut next = self.selected;
        for _ in 0..len {
            next = (next + 1) % len;
            if self.entries[self.visible[next]].unavailable.is_none() {
                break;
            }
        }
        self.selected = next;
    }

    /// Page and wheel movements stop at the last focusable command.
    pub(crate) fn scroll(&mut self, motion: crate::scroll::Scroll) {
        let enabled: Vec<_> = self
            .visible_entries()
            .enumerate()
            .filter_map(|(i, entry)| entry.unavailable.is_none().then_some(i))
            .collect();
        if let Some(current) = enabled.iter().position(|&i| i == self.selected) {
            self.selected = enabled[motion.position(current, enabled.len(), MAX_ROWS)];
        }
    }

    pub(crate) fn tab(&self) -> PaletteAction {
        match self.selected_entry() {
            Some(entry) => PaletteAction::Complete(entry.name.to_owned()),
            None => PaletteAction::Handled,
        }
    }

    /// Enter: run the selection. An exact typed command always runs as
    /// typed (including unsupported ones, whose own notice explains why),
    /// so the palette can never turn `/help` into something else.
    pub(crate) fn enter(&self, composer: &str) -> PaletteAction {
        let typed = composer.trim();
        if self.entries.iter().any(|entry| entry.name == typed) {
            return PaletteAction::Run(typed.to_owned());
        }
        match self.selected_entry() {
            Some(entry) if entry.unavailable.is_some() => PaletteAction::Refuse(format!(
                "{} is unavailable: {}",
                entry.name,
                entry.unavailable.unwrap_or("not supported")
            )),
            Some(entry) => PaletteAction::Run(entry.name.to_owned()),
            None => PaletteAction::Close,
        }
    }
}

/// The palette opens only when `/` became the whole composer text: a slash
/// typed mid-text (paths, fractions, URLs) is ordinary text.
pub(crate) fn should_open(composer_after_insert: &str, typed: char) -> bool {
    typed == '/' && composer_after_insert == "/"
}

// ── Paint ───────────────────────────────────────────────────────────────────

/// Maximum list rows; the island never covers more than half the field.
const MAX_ROWS: usize = 8;
const NO_MATCH: &str = "No matching command";
const NO_MATCH_COMPACT: &str = "No matches";

fn no_match_message(width: usize) -> &'static str {
    if width >= NO_MATCH.len() {
        NO_MATCH
    } else {
        NO_MATCH_COMPACT
    }
}

/// The palette is anchored to the composer's left edge and sits directly
/// above the dock (rows `dock_y - 1` upward), like a dropdown pinned to the
/// input it filters. Returns the painted rectangle.
pub(crate) fn palette_rect(
    cols: usize,
    dock_y: usize,
    dock_x: usize,
    dock_width: usize,
    rows_wanted: usize,
) -> Option<Rect> {
    let width = match layout_tier(cols) {
        crate::picker::LayoutTier::Regular | crate::picker::LayoutTier::Wide => dock_width.min(72),
        crate::picker::LayoutTier::Compact
        | crate::picker::LayoutTier::Minimal
        | crate::picker::LayoutTier::Recovery => dock_width,
    };
    // The caller supplies the lower anchor within the transcript field.
    // Reserve the notice band and fit complete border + list + hint rows.
    let available = dock_y.saturating_sub(crate::state::FIELD_TOP);
    let list = rows_wanted
        .clamp(1, MAX_ROWS)
        .min(available.saturating_sub(3));
    if width < 20 || list == 0 {
        return None;
    }
    let height = list + 3;
    let y = dock_y - height;
    Some(Rect::new(
        dock_x.min(cols.saturating_sub(width)),
        y,
        width,
        height,
    ))
}

/// One-row strip used when the full island does not fit (short terminals).
///
/// Like the session switcher and inspector fallbacks it sits on the row
/// directly above the dock, and it shows the selected command (or its
/// unavailable reason) plus the keys, so `/` never silently shows nothing.
pub(crate) fn paint_palette_fallback(
    surface: &mut Surface<'_>,
    palette: &Palette,
    row: usize,
    theme: &Theme,
) {
    let glyph = surface.glyph();
    let width = surface.width();
    let style = CellStyle {
        fg: theme.on_surface,
        bg: theme.surface_container_high,
        ..CellStyle::default()
    };
    surface.fill(Rect::new(0, row, width, 1), style);
    let Some(entry) = palette.selected_entry() else {
        // No command to complete or run: give the empty state the space
        // normally used by the rail and action hints.
        let close = "Esc close";
        let show_close = width > NO_MATCH_COMPACT.len() + close.len();
        let body_width = if show_close {
            width - close.len() - 1
        } else {
            width
        };
        surface.text(0, row, body_width, no_match_message(body_width), style);
        if show_close {
            surface.text(width - close.len(), row, close.len(), close, style);
        }
        return;
    };
    let count = format!("{}/{}", palette.visible_len(), palette.entries.len());
    let keys = if width >= 60 {
        format!("Tab complete · Enter run · Esc close · {count}")
    } else {
        count
    };
    let keys = if glyph == GlyphTier::Ascii {
        keys.replace('·', "|")
    } else {
        keys
    };
    let body = match entry.unavailable {
        Some(reason) => format!("{} unavailable: {reason}", entry.name),
        None => format!("{}  {}", entry.name, entry.description),
    };
    let rail = structural_glyph(glyph, '▸', '>');
    let keys_width = keys.width();
    // One gutter cell keeps the clipped body from touching the key hints.
    let body_width = width.saturating_sub(keys_width + 4);
    let text = format!(" {rail} {body}");
    surface.text(
        0,
        row,
        body_width + 3,
        &clip_cells(&text, body_width + 3, glyph),
        style,
    );
    if width > keys_width + 1 {
        surface.text(width - keys_width - 1, row, keys_width, &keys, style);
    }
}

pub(crate) fn paint_palette(
    surface: &mut Surface<'_>,
    palette: &Palette,
    rect: Rect,
    theme: &Theme,
    motion: &crate::color_anim::RowMotion,
) {
    let glyph = surface.glyph();
    let chrome = island_styles(theme, IslandRung::Panel);
    let base = chrome.base;
    let muted = chrome.muted;
    // Unavailable commands sink to `faint`, the sanctioned marginalia ink
    // (spec §2): the reason word still carries the signal, never the tint.
    let dim = CellStyle {
        fg: theme.faint,
        ..base
    };
    // M3 Expressive rank 5: the selected row swaps outright to the secondary
    // container pair — the same selection voice as the model picker. The
    // selection pair stays reserved for text selection. The name remaps to
    // the sanctioned container ink (primary on this wash sits below the 4.5
    // text floor); the rail + bold weight carry the identity.
    let selected = CellStyle {
        fg: theme.on_secondary_container,
        bg: theme.secondary_container,
        bold: true,
        ..CellStyle::default()
    };
    let selected_name = CellStyle {
        fg: theme.on_secondary_container,
        bg: theme.secondary_container,
        bold: true,
        ..CellStyle::default()
    };
    surface.fill(rect, base);
    island_frame(surface, rect, chrome.border, false);
    let interior = Rect::new(
        rect.x + 2,
        rect.y + 1,
        rect.w.saturating_sub(4),
        rect.h.saturating_sub(2),
    );
    let list_rows = interior.h.saturating_sub(1);
    let start = palette
        .selected
        .saturating_sub(list_rows.saturating_sub(1))
        .min(palette.visible_len().saturating_sub(list_rows));
    let name_width = palette
        .visible_entries()
        .map(|entry| entry.name.width())
        .max()
        .unwrap_or(8)
        .min(16);
    if palette.visible_len() == 0 {
        surface.text(
            interior.x,
            interior.y,
            interior.w,
            no_match_message(interior.w),
            muted,
        );
    }
    for (offset, entry) in palette
        .visible_entries()
        .enumerate()
        .skip(start)
        .take(list_rows)
    {
        let y = interior.y + offset - start;
        let is_selected = offset == palette.selected;
        // Rank 5: an unavailable command is DISABLED — faint ink, no state
        // layer, never focusable. It takes neither the selection wash nor a
        // RowMotion override; the reason word carries the signal.
        let disabled = entry.unavailable.is_some();
        let show_selected = is_selected && !disabled;
        let animated = if disabled {
            None
        } else {
            motion.row(crate::color_anim::SurfaceId::Palette, offset)
        };
        let piece_style = |normal: CellStyle| match animated {
            Some(m) => CellStyle {
                bg: m.bg,
                fg: m.fg.unwrap_or(normal.fg),
                bold: m.bold || normal.bold,
                ..normal
            },
            None if show_selected => selected,
            None => normal,
        };
        let row_style = if disabled { base } else { piece_style(base) };
        surface.fill(
            Rect::new(rect.x + 1, y, rect.w.saturating_sub(2), 1),
            row_style,
        );
        let rail = if is_selected {
            structural_glyph(glyph, '▸', '>')
        } else {
            ' '
        };
        surface.text(
            interior.x,
            y,
            1,
            &rail.to_string(),
            if disabled { dim } else { row_style },
        );
        let mut x = interior.x + 2;
        let name_style = if disabled {
            dim
        } else if show_selected {
            selected_name
        } else {
            match animated {
                Some(m) => CellStyle {
                    bg: m.bg,
                    fg: m.fg.unwrap_or(chrome.title.fg),
                    bold: m.bold || chrome.title.bold,
                    ..chrome.title
                },
                None => chrome.title,
            }
        };
        let name = format!("{:<name_width$}", entry.name);
        x += surface.text(x, y, interior.right().saturating_sub(x), &name, name_style);
        x += 2;
        let (text, text_style) = match entry.unavailable {
            Some(reason) => (format!("unavailable: {reason}"), dim),
            None => (entry.description.to_owned(), piece_style(muted)),
        };
        let width = interior.right().saturating_sub(x);
        surface.text(x, y, width, &clip_cells(&text, width, glyph), text_style);
    }
    let hint_y = interior.bottom().saturating_sub(1);
    let count = format!("{}/{}", palette.visible_len(), palette.entries.len());
    // Keep Esc at the right edge. With matches, keep Enter beside it;
    // without matches, there is no selection to run or navigate.
    let has_matches = palette.visible_len() > 0;
    let pair = if !has_matches {
        "Esc close"
    } else if interior.w >= 40 {
        "Enter run · Esc close"
    } else {
        "Enter · Esc"
    };
    let pair = if glyph == GlyphTier::Ascii {
        pair.replace('·', "|")
    } else {
        pair.to_owned()
    };
    let pair_width = pair.chars().count();
    let pair_x = interior.right().saturating_sub(pair_width);
    let left_edge = pair_x.saturating_sub(2);
    let mut x = interior.x;
    // The filtered/total count is a fact: it paints before the affordances
    // that may drop (§3.6: hints drop before facts).
    if x + count.len() <= left_edge {
        x += surface.text(x, hint_y, left_edge.saturating_sub(x), &count, muted) + 2;
    }
    let nav = if !has_matches {
        ""
    } else if interior.w >= 64 {
        "Up/Down select · Tab complete"
    } else if interior.w >= 50 {
        "Up/Down select"
    } else {
        ""
    };
    let nav = if glyph == GlyphTier::Ascii {
        nav.replace('·', "|")
    } else {
        nav.to_owned()
    };
    if !nav.is_empty() && x + nav.width() <= left_edge {
        surface.text(x, hint_y, left_edge.saturating_sub(x), &nav, muted);
    }
    if pair_width < interior.w {
        surface.text(pair_x, hint_y, pair_width, &pair, muted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picker::surface_text;
    use crate::surface::CellState;

    fn names(palette: &Palette) -> Vec<&'static str> {
        palette.visible_entries().map(|entry| entry.name).collect()
    }

    #[test]
    fn empty_query_lists_the_whole_registry_with_all_commands_available() {
        let palette = Palette::new();
        assert_eq!(
            palette.visible_len(),
            crate::commands::all_commands().count()
        );
        let names = names(&palette);
        assert_eq!(names[0], "/help");
        assert!(
            palette
                .visible_entries()
                .all(|entry| entry.unavailable.is_none()),
            "expected all 34 commands to be available"
        );
    }

    #[test]
    fn filtering_ranks_prefix_then_substring_then_subsequence_then_description() {
        let mut palette = Palette::new();
        assert!(palette.sync("/th"));
        assert_eq!(
            names(&palette)[..4],
            ["/thinking", "/theme reload", "/theme dark", "/theme light"]
        );
        assert!(palette.sync("/theme d"));
        assert_eq!(names(&palette), ["/theme dark"]);
        assert!(palette.sync("/transcript"));
        assert!(names(&palette).contains(&"/clear"), "description match");
        assert!(palette.sync("/zzzz"));
        assert_eq!(palette.visible_len(), 0);
    }

    #[test]
    fn filtering_is_deterministic_across_query_changes() {
        let mut palette = Palette::new();
        let all = names(&palette);
        assert!(palette.sync("/a"));
        let ranked = names(&palette);
        assert_eq!(ranked.first(), Some(&"/agent"), "prefix stays ranked first");
        assert_eq!(palette.tab(), PaletteAction::Complete("/agent".into()));
        assert_eq!(palette.enter("/a"), PaletteAction::Run("/agent".into()));
        palette.move_down();
        assert!(palette.selected_entry().unwrap().unavailable.is_none());
        assert!(palette.sync("/zzz-no-match"));
        palette.move_up();
        palette.move_down();
        assert_eq!(palette.tab(), PaletteAction::Handled);
        assert_eq!(palette.enter("/zzz-no-match"), PaletteAction::Close);
        assert!(palette.sync("/"));
        assert_eq!(names(&palette), all);
        assert_eq!(palette.selected_entry().unwrap().name, "/help");
        assert!(palette.sync("/A"));
        assert_eq!(names(&palette), ranked);
        assert_eq!(palette.selected_entry().unwrap().name, "/agent");
    }

    #[test]
    fn no_match_message_survives_on_the_narrow_island_and_short_terminal_strip() {
        let mut palette = Palette::new();
        assert!(palette.sync("/zzz-no-match"));
        let island = paint(22, GlyphTier::Ascii, &palette);
        assert!(island.contains("No matches"), "{island}");
        assert!(island.contains("Esc close"), "{island}");
        assert!(!island.contains("Enter"), "{island}");

        let theme = Theme::stock_for_tests(crate::theme::ThemeMode::Dark);
        for cols in [16, 20, 60, 80] {
            let mut buffer = vec![vec![CellState::default(); cols]];
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::Ascii);
            paint_palette_fallback(&mut surface, &palette, 0, &theme);
            let strip = surface_text(&buffer, Rect::new(0, 0, cols, 1)).join("\n");
            assert!(strip.contains("No match"), "{cols}: {strip}");
            assert!(!strip.contains("Enter"), "{cols}: {strip}");
            assert!(!strip.contains("Tab"), "{cols}: {strip}");
        }
    }

    #[test]
    fn short_queries_do_not_match_on_descriptions() {
        let mut palette = Palette::new();
        palette.sync("/t");
        assert!(palette.visible_len() < crate::commands::all_commands().count());
        assert!(names(&palette).iter().all(|name| name.contains('t')));
    }

    #[test]
    fn arguments_and_mid_text_slashes_are_not_owned_by_the_palette() {
        let mut palette = Palette::new();
        assert!(!palette.sync("hello /help"));
        assert!(!palette.sync("/help me"));
        assert!(!palette.sync("/find\nmore"));
        assert!(palette.sync("/"));
    }

    #[test]
    fn tab_completes_enter_runs_and_unavailable_commands_are_refused_with_the_reason() {
        let mut palette = Palette::new();
        palette.sync("/mod");
        assert_eq!(palette.tab(), PaletteAction::Complete("/model".into()));
        assert_eq!(palette.enter("/mod"), PaletteAction::Run("/model".into()));
        // An exact typed command runs as typed even if another row is selected.
        palette.sync("/help");
        palette.move_down();
        assert_eq!(palette.enter("/help"), PaletteAction::Run("/help".into()));
        // Typed exactly: submitted as typed.
        palette.sync("/undo");
        assert_eq!(palette.enter("/undo"), PaletteAction::Run("/undo".into()));
        // Prefix-selected daemon-backed command runs cleanly.
        palette.sync("/und");
        assert_eq!(palette.enter("/und"), PaletteAction::Run("/undo".into()));
        palette.sync("/zzzz");
        assert_eq!(palette.enter("/zzzz"), PaletteAction::Close);
    }

    #[test]
    fn slash_opens_only_at_the_start_of_an_empty_composer() {
        assert!(should_open("/", '/'));
        assert!(!should_open("a/", '/'));
        assert!(!should_open("src/", '/'));
        assert!(!should_open("//", '/'));
        assert!(!should_open("x", 'x'));
    }

    #[test]
    fn selection_wraps_in_both_directions() {
        let mut palette = Palette::new();
        palette.move_up();
        // Rank 5: the wrap lands on the last AVAILABLE entry — disabled
        // rows are never focusable.
        let entries: Vec<_> = palette.visible_entries().collect();
        let last_available = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.unavailable.is_none())
            .map(|(index, _)| index)
            .next_back()
            .expect("an available command exists");
        assert_eq!(palette.selected, last_available);
        palette.move_down();
        assert_eq!(palette.selected, 0);
    }

    fn paint(cols: usize, glyph: GlyphTier, palette: &Palette) -> String {
        let rows = 24;
        let dock_y = rows - 4;
        let dock_width = 76.min(cols - 2);
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        let rect = palette_rect(cols, dock_y, 1, dock_width, palette.visible_len()).unwrap();
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, glyph);
            paint_palette(
                &mut surface,
                palette,
                rect,
                &theme,
                &crate::color_anim::RowMotion::default(),
            );
        }
        surface_text(&buffer, rect).join("\n")
    }

    #[test]
    fn island_sits_above_the_dock_with_rail_names_reasons_and_hints() {
        let mut palette = Palette::new();
        palette.sync("/und");
        let wide = paint(120, GlyphTier::UnicodeSafe, &palette);
        assert!(wide.contains("▸ /undo"), "{wide}");
        assert!(wide.contains("daemon-backed"), "{wide}");
        assert!(wide.contains("Tab complete"), "{wide}");
        let narrow = paint(60, GlyphTier::Ascii, &palette);
        assert!(narrow.contains("> /undo"), "{narrow}");
        assert!(narrow.is_ascii(), "{narrow}");
        let rect = palette_rect(120, 20, 1, 76, 30).unwrap();
        assert_eq!(rect.bottom(), 20, "the island ends on the dock's top edge");
        assert!(rect.h <= MAX_ROWS + 3);
    }

    #[test]
    fn selected_row_rides_the_secondary_container_not_the_selection_pair() {
        let mut palette = Palette::new();
        // An AVAILABLE command: unavailable rows are disabled (faint, no
        // layer) and never take the selection wash.
        palette.sync("/theme");
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        let cols = 120;
        let rows = 24;
        let rect =
            palette_rect(cols, rows - 4, 1, 76.min(cols - 2), palette.visible_len()).unwrap();
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::UnicodeSafe);
            paint_palette(
                &mut surface,
                &palette,
                rect,
                &theme,
                &crate::color_anim::RowMotion::default(),
            );
        }
        // M3 Expressive rank 5: the selected row swaps to the secondary
        // container pair, the same selection voice as the model picker.
        let selected_row = &buffer[rect.y + 1];
        assert!(
            selected_row.iter().any(|cell| {
                cell.style.bg == theme.secondary_container
                    && cell.style.fg == theme.on_secondary_container
            }),
            "selected row is not the secondary container wash"
        );
        assert!(
            !selected_row
                .iter()
                .any(|cell| cell.style.bg == theme.selection_bg),
            "selected row still uses the text-selection pair"
        );
    }

    /// Rank 5: disabled (unavailable) rows sink to faint, take NO state
    /// layer, and are never focusable — navigation skips them.
    #[test]
    fn unavailable_rows_are_faint_and_navigation_skips_them() {
        let mut palette = Palette::new();
        palette.entries.push(PaletteEntry {
            name: "/synthetic-unavail",
            description: "unsupported: synthetic test entry",
            unavailable: Some("synthetic test entry"),
        });
        palette.sync("/");
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        // Every visible entry: navigation must never land on an unavailable
        // one while any available entry exists.
        for _ in 0..palette.visible_len() * 2 {
            palette.move_down();
            let entry = palette.selected_entry().expect("selection exists");
            assert!(
                entry.unavailable.is_none(),
                "navigation focused unavailable {}",
                entry.name
            );
        }
        for _ in 0..palette.visible_len() * 2 {
            palette.move_up();
            let entry = palette.selected_entry().expect("selection exists");
            assert!(entry.unavailable.is_none());
        }
        // An unavailable row paints faint on the base fill — no wash.
        palette.sync("/synthetic-unavail");
        let cols = 120;
        let rows = 24;
        let rect =
            palette_rect(cols, rows - 4, 1, 76.min(cols - 2), palette.visible_len()).unwrap();
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::UnicodeSafe);
            paint_palette(
                &mut surface,
                &palette,
                rect,
                &theme,
                &crate::color_anim::RowMotion::default(),
            );
        }
        // Scope inside the frame: the island border shares the physical row.
        let row = &buffer[rect.y + 1];
        let offender =
            row[rect.x + 1..rect.right() - 1]
                .iter()
                .find_map(|cell| match &cell.content {
                    crate::surface::CellContent::Grapheme(text) if !text.trim().is_empty() => {
                        let ok = cell.style.fg == theme.faint
                            && cell.style.bg != theme.secondary_container
                            && cell.style.bg != theme.menu;
                        if ok {
                            None
                        } else {
                            Some((text.clone(), cell.style))
                        }
                    }
                    _ => None,
                });
        assert!(
            offender.is_none(),
            "disabled row must be faint with no state layer: {offender:?} (faint={:?})\n{}",
            theme.faint,
            surface_text(&buffer, rect).join("\n")
        );
    }

    #[test]
    fn accept_and_close_keys_stay_visible_at_every_width() {
        let palette = Palette::new();
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        for cols in [120, 80, 60, 40, 24] {
            let rows = 24;
            let rect = palette_rect(cols, rows - 4, 1, (cols - 2).min(76), palette.visible_len());
            let Some(rect) = rect else { continue };
            let mut buffer = vec![vec![CellState::default(); cols]; rows];
            {
                let mut surface = Surface::new(&mut buffer, cols, GlyphTier::Ascii);
                paint_palette(
                    &mut surface,
                    &palette,
                    rect,
                    &theme,
                    &crate::color_anim::RowMotion::default(),
                );
            }
            let text = surface_text(&buffer, rect).join("\n");
            assert!(
                text.contains("Enter") && text.contains("Esc"),
                "accept/close pair lost at {cols} cols:\n{text}"
            );
        }
    }
}

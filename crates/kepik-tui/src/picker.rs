//! Model picker surface (M3E tonal island, local filtering only).
//!
//! The picker paints daemon-provided ids and local cursor state. It never
//! issues RPCs: Enter is routed by `app` and only a confirmed daemon response
//! closes the surface.

use crate::capability::GlyphTier;
use crate::models::{CatalogSource, ModelPicker};
use crate::surface::{
    centered_island, structural_glyph, CellContent, CellState, CellStyle, Rect, Surface,
};
use crate::theme::Theme;
use crossterm::style::Color;

// ── Shared island chrome (spec §6.11) ────────────────────────────────────────
//
// One vocabulary for every modal island: a panel fill, a closed outline
// frame, a primary title, selection-pair rows, and muted meta. The helpers
// live here (beside `surface_text`, the other shared island helper) so the
// gate, picker, palette, help, inspector, and switcher cannot drift apart.

/// Tonal rung of an island (spec §3.1). The five modal islands sit on the
/// panel rung; the session switcher, like the approval and ask gates, sits
/// one rung higher because it can take irreversible actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IslandRung {
    /// `surface_container_high` — picker, palette, help, inspector.
    Panel,
    /// `surface_container_highest` — gate and session switcher only.
    Element,
}

impl IslandRung {
    pub(crate) fn fill(self, theme: &Theme) -> Color {
        match self {
            Self::Panel => theme.surface_container_high,
            Self::Element => theme.surface_container_highest,
        }
    }
}

/// The standard island inks on one rung, derived once per paint.
pub(crate) struct IslandStyles {
    pub(crate) fill: Color,
    pub(crate) base: CellStyle,
    pub(crate) muted: CellStyle,
    pub(crate) title: CellStyle,
    pub(crate) border: CellStyle,
    pub(crate) selected: CellStyle,
}

pub(crate) fn island_styles(theme: &Theme, rung: IslandRung) -> IslandStyles {
    let fill = rung.fill(theme);
    let style = |fg: Color| CellStyle {
        fg,
        bg: fill,
        ..CellStyle::default()
    };
    IslandStyles {
        fill,
        base: style(theme.on_surface),
        muted: style(theme.on_surface_variant),
        title: CellStyle {
            bold: true,
            ..style(theme.primary)
        },
        border: style(theme.outline),
        // M3 Expressive rank 5: selected/activated rows swap outright to the
        // secondary container with its sanctioned ink — ONE selection voice
        // across picker/palette/inspector/switcher (and the gate/help islands
        // that share this vocabulary). The selection pair stays reserved for
        // text selection and the inspector edit well.
        selected: CellStyle {
            fg: theme.on_secondary_container,
            bg: theme.secondary_container,
            bold: true,
            ..CellStyle::default()
        },
    }
}

/// Closed single-line outline frame. L3 modals (approval/ask gate, session
/// switcher) take `rounded = true`: `╭╮╰╯` in the Unicode tier, `+-+-`
/// in ASCII (spec §4); every other surface stays square.
pub(crate) fn island_frame(surface: &mut Surface<'_>, rect: Rect, style: CellStyle, rounded: bool) {
    let rect = rect.clamp(surface.width(), surface.height());
    if rect.is_empty() {
        return;
    }
    let (top_left, top_right, bottom_left, bottom_right) = match (surface.glyph(), rounded) {
        (GlyphTier::UnicodeSafe, true) => ('╭', '╮', '╰', '╯'),
        (GlyphTier::UnicodeSafe, false) => ('┌', '┐', '└', '┘'),
        (GlyphTier::Ascii, _) => ('+', '+', '+', '+'),
    };
    let horizontal = structural_glyph(surface.glyph(), '─', '-');
    let vertical = structural_glyph(surface.glyph(), '│', '|');
    let cell = |ch: char| CellState {
        content: CellContent::Grapheme(ch.into()),
        style,
    };
    let put = |surface: &mut Surface<'_>, x: usize, y: usize, ch: char| {
        if let Some(row) = surface.row_mut(y) {
            if let Some(target) = row.get_mut(x) {
                *target = cell(ch);
            }
        }
    };
    if rect.h == 1 {
        for x in rect.x..rect.right() {
            put(surface, x, rect.y, horizontal);
        }
        return;
    }
    if rect.w < 2 {
        for y in rect.y..rect.bottom() {
            put(surface, rect.x, y, vertical);
        }
        return;
    }
    put(surface, rect.x, rect.y, top_left);
    put(surface, rect.right() - 1, rect.y, top_right);
    put(surface, rect.x, rect.bottom() - 1, bottom_left);
    put(surface, rect.right() - 1, rect.bottom() - 1, bottom_right);
    for x in rect.x + 1..rect.right() - 1 {
        put(surface, x, rect.y, horizontal);
        put(surface, x, rect.bottom() - 1, horizontal);
    }
    for y in rect.y + 1..rect.bottom() - 1 {
        put(surface, rect.x, y, vertical);
        put(surface, rect.right() - 1, y, vertical);
    }
}

/// The shared live layout tier (spec §3.5), recomputed from the frame width
/// on every paint. Every island reads this tier — none keeps a private
/// breakpoint, so a frame can never mix treatments across surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayoutTier {
    /// 120 columns and up.
    Regular,
    /// 80-119 columns.
    Wide,
    /// 60-79 columns.
    Compact,
    /// 20-59 columns.
    Minimal,
    /// Below 20 columns: recovery-screen territory.
    Recovery,
}

pub(crate) fn layout_tier(cols: usize) -> LayoutTier {
    match cols {
        0..=19 => LayoutTier::Recovery,
        20..=59 => LayoutTier::Minimal,
        60..=79 => LayoutTier::Compact,
        80..=119 => LayoutTier::Wide,
        _ => LayoutTier::Regular,
    }
}

/// Standard island width for a tier: the capped width while the tier can
/// host it, near-full width below that. `max` is the island's own design
/// cap (e.g. [`PICKER_MAX_WIDTH`]); the margins stay tier-independent.
pub(crate) fn island_width(tier: LayoutTier, cols: usize, max: usize) -> usize {
    match tier {
        LayoutTier::Regular | LayoutTier::Wide => max.min(cols.saturating_sub(4)),
        LayoutTier::Compact | LayoutTier::Minimal | LayoutTier::Recovery => cols.saturating_sub(2),
    }
}

/// The picker stays readable on wide terminals instead of stretching a single
/// row across the field. Compact terminals still get an opaque island.
pub(crate) const PICKER_MAX_WIDTH: usize = 72;
/// Below this width the capacity column and long key hints are dropped.
const PICKER_DETAIL_MIN_WIDTH: usize = 52;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PickerGeometry {
    pub(crate) panel: Rect,
    /// Rows available for model entries inside the island.
    pub(crate) list_rows: usize,
    pub(crate) start: usize,
}

/// Geometry is deterministic from terminal size, list length, and selection.
/// The panel sits slightly above center so the dock stays visible beneath it.
pub(crate) fn picker_geometry(
    cols: usize,
    rows: usize,
    visible_len: usize,
    selected: usize,
) -> Option<PickerGeometry> {
    let compact = matches!(
        layout_tier(cols),
        LayoutTier::Compact | LayoutTier::Minimal | LayoutTier::Recovery
    ) || rows < 16;
    let width = if compact {
        cols.saturating_sub(2)
    } else {
        PICKER_MAX_WIDTH.min(cols.saturating_sub(4))
    };
    // Border + title + filter + seam + hint + border.
    let chrome = 6;
    let desired = visible_len
        .saturating_add(chrome)
        .min(rows.saturating_sub(4));
    let desired = desired.max(chrome + 1);
    let panel = centered_island(cols, rows, width, desired, 2)?;
    let interior = panel.inset(1, 1);
    if interior.h < 4 {
        return None;
    }
    // Title, filter, seam, and the key-hint row are chrome; only the rows
    // between them may hold model entries.
    let list_rows = interior.h.saturating_sub(4).max(1);
    let start = window_start(selected, list_rows, visible_len);
    Some(PickerGeometry {
        panel,
        list_rows,
        start,
    })
}

/// Keep the selected row visible without centering jitter on every key.
fn window_start(selected: usize, list_rows: usize, total: usize) -> usize {
    if total <= list_rows {
        return 0;
    }
    let half = list_rows / 2;
    selected
        .saturating_sub(half)
        .min(total.saturating_sub(list_rows))
}

fn marker(glyph: GlyphTier, unicode: char, ascii: char) -> String {
    structural_glyph(glyph, unicode, ascii).to_string()
}

pub(crate) fn paint_picker(
    surface: &mut Surface<'_>,
    picker: &ModelPicker,
    theme: &Theme,
    motion: &crate::color_anim::RowMotion,
) {
    let geometry = picker_geometry(
        surface.width(),
        surface.height(),
        picker.visible_len(),
        picker.selected,
    );
    let Some(geometry) = geometry else {
        paint_picker_fallback(surface, picker, theme);
        return;
    };
    let panel = geometry.panel;
    let glyph = surface.glyph();
    let chrome = island_styles(theme, IslandRung::Panel);
    let base = chrome.base;
    let muted = chrome.muted;
    let primary = chrome.title;
    let accent = crate::surface::CellStyle {
        fg: theme.accent,
        bg: chrome.fill,
        ..crate::surface::CellStyle::default()
    };
    let error = crate::surface::CellStyle {
        fg: theme.error,
        bg: chrome.fill,
        ..crate::surface::CellStyle::default()
    };
    // A degraded catalog source is a fact, not a failure: the word carries
    // the meaning, so it rides the warning voice with its glyph instead of
    // tone-only error ink (spec §6.2).
    let degraded = crate::surface::CellStyle {
        fg: theme.warning,
        bg: chrome.fill,
        bold: true,
        ..crate::surface::CellStyle::default()
    };
    let border_style = chrome.border;
    // M3 Expressive rank 5: the selected row swaps outright to the secondary
    // container pair (the shared island selection voice); the crossfade
    // between rows arrives as a presentation-only RowMotion override.
    let selected_style = crate::surface::CellStyle {
        fg: theme.on_secondary_container,
        bg: theme.secondary_container,
        bold: true,
        ..crate::surface::CellStyle::default()
    };

    surface.fill(panel, base);
    island_frame(surface, panel, border_style, false);

    let interior = panel.inset(1, 1);
    let name = "MODEL";
    surface.text(interior.x, interior.y, interior.w, name, primary);
    let count = format!("{}/{}", picker.visible_len(), picker.entries().len());
    let source = picker.source.label();
    let right = if picker.source.is_degraded() {
        format!("{count}  ⚠ {source}")
    } else {
        format!("{count}  {source}")
    };
    let right_width = right.chars().count();
    if right_width < interior.w.saturating_sub(name.len() + 1) {
        surface.text(
            interior.x + interior.w - right_width,
            interior.y,
            right_width,
            &right,
            if picker.source.is_degraded() {
                degraded
            } else {
                muted
            },
        );
    } else if interior.w >= name.len() + 2 {
        surface.text(
            interior.x + interior.w - source.len().min(interior.w),
            interior.y,
            source.len(),
            source,
            muted,
        );
    }

    // Filter line: the caret is not painted, so the query stays visible on a
    // terminal that cannot show a block cursor inside a filled island.
    let filter_prefix = "FILTER";
    surface.text(
        interior.x,
        interior.y + 1,
        filter_prefix.len(),
        filter_prefix,
        muted,
    );
    let filter_x = interior.x + filter_prefix.len() + 2;
    let filter_width = interior.w.saturating_sub(filter_prefix.len() + 2);
    if picker.query.is_empty() {
        surface.text(
            filter_x,
            interior.y + 1,
            filter_width,
            "type to filter",
            muted,
        );
    } else {
        surface.text(filter_x, interior.y + 1, filter_width, &picker.query, base);
    }

    surface.seam(interior, interior.y + 2, border_style);
    let list = Rect::new(interior.x, interior.y + 3, interior.w, geometry.list_rows);

    if picker.visible_len() == 0 {
        let message = if picker.source == CatalogSource::Loading {
            "Loading model catalog..."
        } else if picker.is_filtering() {
            "No models match this filter"
        } else {
            "No model ids returned"
        };
        let message_style = if message.starts_with("No") {
            error
        } else {
            muted
        };
        if list.h > 0 {
            let x = list.x + list.w.saturating_sub(message.chars().count()) / 2;
            surface.text(x, list.y, list.w, message, message_style);
        }
    } else {
        let selected_live = picker.selected.saturating_sub(geometry.start);
        for (offset, entry) in picker
            .visible_entries()
            .skip(geometry.start)
            .take(geometry.list_rows)
            .enumerate()
        {
            let y = list.y + offset;
            let is_selected = offset == selected_live;
            // Rank 5/6: a presentation-only RowMotion override carries the
            // animated wash (selection crossfade, hover/press state layer).
            // Selection remaps every piece to the sanctioned ink + bold;
            // hover/press wash the fill and keep the row's own inks.
            let animated = motion.row(
                crate::color_anim::SurfaceId::Picker,
                geometry.start + offset,
            );
            let piece_style = |normal: crate::surface::CellStyle| match animated {
                Some(m) => crate::surface::CellStyle {
                    bg: m.bg,
                    fg: m.fg.unwrap_or(normal.fg),
                    bold: m.bold || normal.bold,
                    ..normal
                },
                None if is_selected => selected_style,
                None => normal,
            };
            let row_style = piece_style(base);
            surface.fill(Rect::new(list.x, y, list.w, 1), row_style);
            let rail = if is_selected {
                marker(glyph, '▸', '>')
            } else {
                " ".to_owned()
            };
            surface.text(list.x, y, 1, &rail, piece_style(primary));
            let current = picker.current.as_deref() == Some(entry.id.as_str());
            let current_marker = if current {
                marker(glyph, '●', '*')
            } else {
                " ".to_owned()
            };
            surface.text(list.x + 2, y, 1, &current_marker, piece_style(accent));
            let capacity = entry.capacity_label();
            let capacity_width = capacity
                .as_ref()
                .map(|capacity| capacity.chars().count())
                .filter(|_| list.w >= PICKER_DETAIL_MIN_WIDTH)
                .unwrap_or(0);
            let id_x = list.x + 4;
            let id_width = list
                .w
                .saturating_sub(4 + capacity_width + usize::from(capacity_width > 0) * 2);
            surface.text(id_x, y, id_width, &entry.id, row_style);
            if let Some(capacity) = capacity.filter(|_| capacity_width > 0) {
                surface.text(
                    list.right() - capacity_width,
                    y,
                    capacity_width,
                    &capacity,
                    piece_style(muted),
                );
            }
        }
    }

    let hint_y = interior.bottom().saturating_sub(1);
    let hint = if picker.applying.is_some() {
        "Applying..."
    } else if interior.w < PICKER_DETAIL_MIN_WIDTH {
        "Up/Down move · Enter apply · Esc cancel"
    } else {
        "Up/Down move · type to filter · Enter apply · Esc cancel"
    };
    surface.text(interior.x, hint_y, interior.w, hint, muted);

    if let Some(detail) = picker
        .detail
        .as_deref()
        .filter(|_| picker.source.is_degraded())
    {
        // The island has no spare row for full prose; only the failure state
        // replaces the key hint so the reason is never hidden.
        surface.text(interior.x, hint_y, interior.w, detail, error);
    }
}

/// Tiny terminals cannot host an island. Keep the selected model discoverable
/// in one opaque band above the dock instead of painting a clipped frame.
fn paint_picker_fallback(surface: &mut Surface<'_>, picker: &ModelPicker, theme: &Theme) {
    let Some(row) = crate::state::fallback_row(surface.height()) else {
        return;
    };
    let style = crate::surface::CellStyle {
        fg: theme.on_surface,
        bg: theme.surface_container_high,
        ..crate::surface::CellStyle::default()
    };
    surface.fill(Rect::new(0, row, surface.width(), 1), style);
    let selected = picker
        .selected_entry()
        .map(|entry| entry.id.as_str())
        .unwrap_or("no models");
    let position = if picker.visible_len() == 0 {
        0
    } else {
        picker.selected.min(picker.visible_len() - 1) + 1
    };
    let text = format!(
        " MODEL {position}/{} · {selected} · Esc cancel",
        picker.visible_len()
    );
    surface.text(0, row, surface.width(), &text, style);
}

/// Render a painted surface region to plain text. Continuation cells are
/// skipped; used by unit tests and the frame-dump evidence path.
#[cfg(test)]
pub(crate) fn surface_text(rows: &[Vec<CellState>], rect: Rect) -> Vec<String> {
    let rect = rect.clamp(rows.first().map_or(0, Vec::len), rows.len());
    rows.iter()
        .skip(rect.y)
        .take(rect.h)
        .map(|row| {
            row.iter()
                .skip(rect.x)
                .take(rect.w)
                .filter_map(|cell| match &cell.content {
                    crate::surface::CellContent::Grapheme(text) => Some(text.as_str()),
                    crate::surface::CellContent::Continuation => None,
                })
                .collect::<String>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::parse_catalog;
    use crate::surface::{CellState, Surface};
    use serde_json::json;

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn picker_with(catalog: serde_json::Value) -> ModelPicker {
        let mut picker = ModelPicker::loading(Some("current-model"));
        let (entries, source, detail) = parse_catalog(&catalog);
        picker.set_catalog(entries, source, detail);
        picker
    }

    fn paint(
        cols: usize,
        rows: usize,
        picker: &ModelPicker,
        glyph: GlyphTier,
    ) -> Vec<Vec<CellState>> {
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, glyph);
            paint_picker(
                &mut surface,
                picker,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        buffer
    }

    fn panel_text(
        buffer: &[Vec<CellState>],
        cols: usize,
        rows: usize,
        picker: &ModelPicker,
    ) -> String {
        let geometry = picker_geometry(cols, rows, picker.visible_len(), picker.selected).unwrap();
        surface_text(buffer, geometry.panel).join("\n")
    }

    fn catalog() -> serde_json::Value {
        json!({
            "source": "provider",
            "network_probed": true,
            "models": [
                {"id": "gpt-6-astra", "context_length": 131072},
                {"id": "current-model", "context_length": 200000},
                {"id": "claude-opus-5", "context_length": 200000}
            ]
        })
    }

    #[test]
    fn picker_is_an_opaque_island_with_title_filter_list_and_hints() {
        let picker = picker_with(catalog());
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        let text = panel_text(&buffer, 100, 30, &picker);
        assert!(text.contains("MODEL"), "{text}");
        assert!(text.contains("FILTER"), "{text}");
        assert!(text.contains("type to filter"), "{text}");
        assert!(text.contains("gpt-6-astra"), "{text}");
        assert!(text.contains("current-model"), "{text}");
        assert!(text.contains("Up/Down move"), "{text}");
        assert!(text.contains("3/3"), "{text}");
        assert!(text.contains("live"), "{text}");
    }

    #[test]
    fn selection_and_current_model_have_non_color_markers() {
        let picker = picker_with(catalog());
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        let text = panel_text(&buffer, 100, 30, &picker);
        // current-model is both selected (initial jump) and current.
        assert!(text.contains("▸ ● current-model"), "{text}");
    }

    #[test]
    fn selected_row_paints_the_secondary_container_pair() {
        let theme = theme();
        let picker = picker_with(catalog());
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        // M3 Expressive rank 5: the selected/activated row swaps outright to
        // the secondary container with its sanctioned ink — one consistent
        // selection voice across picker/palette/inspector/switcher. The
        // selection pair stays reserved for text selection.
        let mut rail = None;
        'outer: for (y, row) in buffer.iter().enumerate() {
            for (x, cell) in row.iter().enumerate() {
                if let crate::surface::CellContent::Grapheme(text) = &cell.content {
                    if text.as_str() == "▸" {
                        rail = Some((x, y));
                        break 'outer;
                    }
                }
            }
        }
        let (x, y) = rail.expect("selected row painted its rail");
        let selected = &buffer[y][x];
        assert_eq!(selected.style.fg, theme.on_secondary_container);
        assert_eq!(selected.style.bg, theme.secondary_container);
        // The row fill beside the marker uses the same container pair.
        assert_eq!(buffer[y][x + 3].style.bg, theme.secondary_container);
        assert_eq!(buffer[y][x + 3].style.fg, theme.on_secondary_container);
    }

    /// Rank 5/6: a presentation-only RowMotion override replaces the row
    /// wash (the app computes it from springs + Oklab LUTs); the paint never
    /// owns animation state.
    #[test]
    fn row_motion_override_washes_the_row() {
        let theme = theme();
        let picker = picker_with(catalog());
        let animated = crate::color_anim::RowStyle {
            bg: theme.surface_container_highest,
            fg: None,
            bold: false,
        };
        let mut motion = crate::color_anim::RowMotion::default();
        motion.set_row(
            crate::color_anim::SurfaceId::Picker,
            picker.selected,
            animated,
        );
        let mut buffer = vec![vec![CellState::default(); 100]; 30];
        {
            let mut surface = Surface::new(&mut buffer, 100, GlyphTier::UnicodeSafe);
            paint_picker(&mut surface, &picker, &theme, &motion);
        }
        // The selected row now carries the override wash, keeping its inks
        // (fg = None) — a hover-style layer, not the selection swap.
        let geometry = picker_geometry(100, 30, picker.visible_len(), picker.selected).unwrap();
        let y = geometry.panel.inset(1, 1).y + 3 + (picker.selected - geometry.start);
        assert!(
            buffer[y]
                .iter()
                .any(|cell| cell.style.bg == theme.surface_container_highest),
            "override wash not painted"
        );
    }

    #[test]
    fn capacity_is_right_aligned_and_dropped_when_narrow() {
        let picker = picker_with(catalog());
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        let text = panel_text(&buffer, 100, 30, &picker);
        assert!(text.contains("131k ctx"), "{text}");
        let narrow = paint(44, 20, &picker, GlyphTier::UnicodeSafe);
        let narrow_text = panel_text(&narrow, 44, 20, &picker);
        assert!(!narrow_text.contains("ctx"), "{narrow_text}");
    }

    #[test]
    fn ascii_picker_uses_ascii_structural_markers() {
        let picker = picker_with(catalog());
        let buffer = paint(100, 30, &picker, GlyphTier::Ascii);
        let text = panel_text(&buffer, 100, 30, &picker);
        assert!(text.contains("> * current-model"), "{text}");
        assert!(!text.contains('▸'));
        assert!(!text.contains('●'));
    }

    #[test]
    fn no_match_state_is_explicit_and_keeps_the_query_visible() {
        let mut picker = picker_with(catalog());
        for character in "zzz".chars() {
            picker.push_query_char(character);
        }
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        let text = panel_text(&buffer, 100, 30, &picker);
        assert!(text.contains("zzz"), "{text}");
        assert!(text.contains("No models match this filter"), "{text}");
    }

    #[test]
    fn offline_source_is_labeled_and_can_show_the_reason() {
        let picker = picker_with(json!({
            "source": "session_metadata",
            "network_probed": true,
            "detail": "provider catalog request failed: HTTP 503",
            "models": ["a-model"]
        }));
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        let text = panel_text(&buffer, 100, 30, &picker);
        assert!(text.contains("offline"), "{text}");
        assert!(text.contains("HTTP 503"), "{text}");
    }

    #[test]
    fn loading_state_is_words_not_a_spinner() {
        let picker = ModelPicker::loading(Some("current-model"));
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        let text = panel_text(&buffer, 100, 30, &picker);
        assert!(text.contains("Loading model catalog..."), "{text}");
        assert!(text.contains("loading"), "{text}");
    }

    #[test]
    fn duplicate_catalog_ids_paint_once_with_a_true_denominator() {
        let picker = picker_with(json!({
            "source": "provider",
            "models": ["dup-model", "dup-model", "other-model"]
        }));
        assert_eq!(picker.entries().len(), 2);
        let buffer = paint(100, 30, &picker, GlyphTier::UnicodeSafe);
        let text = panel_text(&buffer, 100, 30, &picker);
        assert_eq!(text.matches("dup-model").count(), 1, "{text}");
        assert!(text.contains("2/2"), "{text}");
    }

    #[test]
    fn long_ids_clip_inside_a_40_column_island() {
        let long = format!("model-{}", "x".repeat(180));
        let picker = picker_with(json!({"source": "provider", "models": [long]}));
        let buffer = paint(40, 20, &picker, GlyphTier::Ascii);
        let geometry = picker_geometry(40, 20, picker.visible_len(), picker.selected).unwrap();
        let text = panel_text(&buffer, 40, 20, &picker);
        assert!(text.contains("MODEL"), "{text}");
        for line in text.lines() {
            assert_eq!(
                line.chars().count(),
                geometry.panel.w,
                "row leaked past the island:\n{text}"
            );
        }
        assert!(text.contains("Up/Down move"), "{text}");
    }

    #[test]
    fn ranked_filtering_is_deterministic_and_selection_wraps() {
        let mut picker = picker_with(json!({
            "source": "provider",
            "models": ["x-opus", "opus-z", "my-o-p-u-s"]
        }));
        for character in "opus".chars() {
            picker.push_query_char(character);
        }
        let ids = picker
            .visible_entries()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["opus-z", "x-opus", "my-o-p-u-s"]);

        picker.move_up();
        assert_eq!(picker.selected_entry().unwrap().id, "my-o-p-u-s");
        picker.move_down();
        assert_eq!(picker.selected_entry().unwrap().id, "opus-z");

        // Replacing the same wire ids in another order yields the same ranked
        // view because catalog sorting supplies deterministic tie-breaking.
        let (entries, source, detail) = parse_catalog(&json!({
            "source": "provider",
            "models": ["my-o-p-u-s", "x-opus", "opus-z"]
        }));
        picker.set_catalog(entries, source, detail);
        let reranked = picker
            .visible_entries()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(reranked, ids);
    }

    #[test]
    fn empty_tiny_picker_fallback_reports_zero_of_zero() {
        let picker = ModelPicker::loading(Some("current-model"));
        let mut buffer = vec![vec![CellState::default(); 18]; 7];
        {
            let mut surface = Surface::new(&mut buffer, 18, GlyphTier::Ascii);
            paint_picker(
                &mut surface,
                &picker,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        let text = surface_text(&buffer, Rect::new(0, 0, 18, 7)).join("\n");
        assert!(text.contains("MODEL 0/0"), "{text}");
        assert!(!text.contains("1/0"), "{text}");
    }

    #[test]
    fn tiny_terminal_falls_back_to_a_single_band_without_panicking() {
        let mut buffer = vec![vec![CellState::default(); 18]; 7];
        {
            let mut surface = Surface::new(&mut buffer, 18, GlyphTier::Ascii);
            paint_picker(
                &mut surface,
                &picker_with(catalog()),
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        let text = surface_text(&buffer, Rect::new(0, 0, 18, 7)).join("\n");
        assert!(text.contains("MODEL"), "{text}");
    }
}

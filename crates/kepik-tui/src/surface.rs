//! Cell-grid primitives shared by the renderer and overlay surfaces.
//!
//! These types deliberately describe painted cells, not source text: the
//! compositor owns sanitization, grapheme width, and continuation cells so a
//! surface can draw without ever touching raw terminal output.

use crate::capability::GlyphTier;
use crossterm::style::Color;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Only renderer-owned structural glyphs are downgraded, never source text.
pub(crate) fn structural_glyph(glyph_tier: GlyphTier, unicode: char, ascii: char) -> char {
    match glyph_tier {
        GlyphTier::Ascii => ascii,
        GlyphTier::UnicodeSafe => unicode,
    }
}

/// The running-state spinner. It is the only motion in the chrome.
pub(crate) fn spinner_glyph(glyph_tier: GlyphTier, phase: usize) -> char {
    if glyph_tier == GlyphTier::Ascii {
        return '*';
    }
    const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    SPINNER[phase % SPINNER.len()]
}

/// A rectangular region of painted cells, in physical terminal coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) w: usize,
    pub(crate) h: usize,
}

impl Rect {
    pub(crate) fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }

    pub(crate) fn right(&self) -> usize {
        self.x.saturating_add(self.w)
    }

    pub(crate) fn bottom(&self) -> usize {
        self.y.saturating_add(self.h)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Intersect with the physical screen. A partially off-screen island is
    /// clipped rather than shifting, so its anchored edge stays honest.
    pub(crate) fn clamp(&self, cols: usize, rows: usize) -> Rect {
        let x = self.x.min(cols);
        let y = self.y.min(rows);
        Rect {
            x,
            y,
            w: self.w.min(cols.saturating_sub(x)),
            h: self.h.min(rows.saturating_sub(y)),
        }
    }

    pub(crate) fn inset(&self, dx: usize, dy: usize) -> Rect {
        Rect {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
            w: self.w.saturating_sub(dx.saturating_mul(2)),
            h: self.h.saturating_sub(dy.saturating_mul(2)),
        }
    }
}

/// A centered tonal island with a preferred height.
///
/// Returns `None` when the terminal cannot hold a readable panel; callers
/// fall back to a one-line notice or the tiny-screen recovery surface.
pub(crate) fn centered_island(
    cols: usize,
    rows: usize,
    max_width: usize,
    desired_height: usize,
    vertical_bias: usize,
) -> Option<Rect> {
    if cols < 24 || rows < 8 {
        return None;
    }
    let width = max_width
        .min(cols.saturating_sub(4))
        .max(24.min(cols.saturating_sub(2)));
    let height = desired_height.min(rows.saturating_sub(4)).max(3);
    if width < 16 || height < 3 {
        return None;
    }
    let x = (cols.saturating_sub(width)) / 2;
    let preferred_y = rows.saturating_sub(height) / 2;
    let y = preferred_y
        .saturating_sub(vertical_bias)
        .min(rows.saturating_sub(height));
    Some(Rect::new(x, y, width, height))
}

/// A view over the renderer's back buffer.
///
/// Surfaces never write to the terminal directly. Every cell goes through the
/// same grapheme-safe layout path as the transcript, so overlays inherit the
/// renderer's sanitization, width handling, and front-buffer diffing.
pub(crate) struct Surface<'a> {
    rows: &'a mut [Vec<CellState>],
    width: usize,
    glyph: GlyphTier,
}

impl<'a> Surface<'a> {
    pub(crate) fn new(rows: &'a mut [Vec<CellState>], width: usize, glyph: GlyphTier) -> Self {
        Self { rows, width, glyph }
    }

    pub(crate) fn width(&self) -> usize {
        self.width
    }

    pub(crate) fn height(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn glyph(&self) -> GlyphTier {
        self.glyph
    }

    #[allow(dead_code)]
    pub(crate) fn row_mut(&mut self, y: usize) -> Option<&mut [CellState]> {
        self.rows.get_mut(y).map(Vec::as_mut_slice)
    }

    /// Fill a rectangle with blank cells of one style. Used to make a tonal
    /// island opaque over the transcript beneath it.
    pub(crate) fn fill(&mut self, rect: Rect, style: CellStyle) {
        let rect = rect.clamp(self.width, self.rows.len());
        if rect.is_empty() {
            return;
        }
        for y in rect.y..rect.bottom() {
            let row = &mut self.rows[y];
            let start = rect.x.min(row.len());
            let end = rect.right().min(row.len());
            for cell in &mut row[start..end] {
                *cell = CellState::blank(style);
            }
        }
    }

    /// Paint one clipped, single-line run and return the cells consumed.
    pub(crate) fn text(
        &mut self,
        x: usize,
        y: usize,
        width: usize,
        text: &str,
        style: CellStyle,
    ) -> usize {
        self.runs(x, y, width, &[(text, style)])
    }

    /// Paint styled runs into one row without wrapping. The caller fills the
    /// row background first when a tonal surface is intended.
    pub(crate) fn runs(
        &mut self,
        x: usize,
        y: usize,
        width: usize,
        runs: &[(&str, CellStyle)],
    ) -> usize {
        let Some(row) = self.rows.get_mut(y) else {
            return 0;
        };
        let width = width
            .min(self.width.saturating_sub(x))
            .min(row.len().saturating_sub(x));
        if width == 0 || x >= row.len() {
            return 0;
        }
        paint_single_line_runs(row, x, width, runs)
    }

    /// Draw a horizontal seam across `rect` at row `y` (inside the rect).
    pub(crate) fn seam(&mut self, rect: Rect, y: usize, style: CellStyle) {
        let rect = rect.clamp(self.width, self.rows.len());
        if rect.is_empty() || y < rect.y || y >= rect.bottom() {
            return;
        }
        let ch = structural_glyph(self.glyph, '─', '-');
        let cell = CellState {
            content: CellContent::Grapheme(ch.into()),
            style,
        };
        for x in rect.x..rect.right() {
            if let Some(target) = self.rows[y].get_mut(x) {
                *target = cell.clone();
            }
        }
    }

    /// A one-cell vertical rail, used to anchor a focused row or an island.
    #[allow(dead_code)]
    pub(crate) fn rail(&mut self, x: usize, y: usize, height: usize, style: CellStyle) {
        let ch = structural_glyph(self.glyph, '┃', '|');
        let cell = CellState {
            content: CellContent::Grapheme(ch.into()),
            style,
        };
        if x >= self.width {
            return;
        }
        let start = y.min(self.rows.len());
        let bottom = y.saturating_add(height).min(self.rows.len());
        for row in &mut self.rows[start..bottom] {
            if let Some(target) = row.get_mut(x) {
                *target = cell.clone();
            }
        }
    }
}

const INLINE_GRAPHEME_MAX: usize = 15;

/// Inline-first UTF-8 grapheme storage for terminal cells.
///
/// Stores up to 15 UTF-8 bytes inline on the stack (covering all ASCII, CJK,
/// box-drawing, spinner, and almost all emoji/combining clusters) with zero
/// heap allocations, falling back to `Box<str>` only for longer clusters.
#[derive(Clone)]
pub(crate) enum GraphemeText {
    Inline {
        len: u8,
        bytes: [u8; INLINE_GRAPHEME_MAX],
    },
    Heap(Box<str>),
}

impl GraphemeText {
    pub(crate) const SPACE: Self = Self::ascii(b' ');

    #[inline]
    pub(crate) const fn ascii(byte: u8) -> Self {
        let mut bytes = [0u8; INLINE_GRAPHEME_MAX];
        bytes[0] = byte;
        Self::Inline { len: 1, bytes }
    }

    #[inline]
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Inline { len, bytes } => {
                // SAFETY: `GraphemeText::Inline` is only constructed from valid
                // UTF-8 (`str`, `char`, or 7-bit ASCII byte).
                std::str::from_utf8(&bytes[..usize::from(*len)]).unwrap_or("")
            }
            Self::Heap(text) => text,
        }
    }

    #[inline]
    pub(crate) fn is_single_ascii(&self) -> bool {
        matches!(self, Self::Inline { len: 1, bytes } if bytes[0] < 0x80)
    }
}

impl std::ops::Deref for GraphemeText {
    type Target = str;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl std::fmt::Debug for GraphemeText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

impl std::fmt::Display for GraphemeText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq for GraphemeText {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Inline {
                    len: a_len,
                    bytes: a_bytes,
                },
                Self::Inline {
                    len: b_len,
                    bytes: b_bytes,
                },
            ) => a_len == b_len && a_bytes[..usize::from(*a_len)] == b_bytes[..usize::from(*b_len)],
            _ => self.as_str() == other.as_str(),
        }
    }
}

impl Eq for GraphemeText {}

impl PartialEq<str> for GraphemeText {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for GraphemeText {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for GraphemeText {
    #[inline]
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl From<&str> for GraphemeText {
    #[inline]
    fn from(value: &str) -> Self {
        let src = value.as_bytes();
        if src.len() <= INLINE_GRAPHEME_MAX {
            let mut bytes = [0u8; INLINE_GRAPHEME_MAX];
            bytes[..src.len()].copy_from_slice(src);
            Self::Inline {
                len: src.len() as u8,
                bytes,
            }
        } else {
            Self::Heap(value.into())
        }
    }
}

impl From<String> for GraphemeText {
    #[inline]
    fn from(value: String) -> Self {
        if value.len() <= INLINE_GRAPHEME_MAX {
            Self::from(value.as_str())
        } else {
            Self::Heap(value.into_boxed_str())
        }
    }
}

impl From<char> for GraphemeText {
    #[inline]
    fn from(value: char) -> Self {
        let mut bytes = [0u8; INLINE_GRAPHEME_MAX];
        let len = value.encode_utf8(&mut bytes).len() as u8;
        Self::Inline { len, bytes }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CellContent {
    Grapheme(GraphemeText),
    /// Occupied by the preceding lead grapheme; never written to the terminal.
    Continuation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CellStyle {
    pub(crate) fg: Color,
    pub(crate) bg: Color,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    /// Real underline (SGR 4): links. Never a color-only signal.
    pub(crate) underline: bool,
    /// Real strikethrough (SGR 9): cancelled intents. Glyph+word still
    /// carries the fact without the attribute.
    pub(crate) strike: bool,
}

impl Default for CellStyle {
    fn default() -> Self {
        Self {
            fg: Color::Reset,
            bg: Color::Reset,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellState {
    pub(crate) content: CellContent,
    pub(crate) style: CellStyle,
}

impl CellState {
    #[inline]
    pub(crate) fn blank(style: CellStyle) -> Self {
        Self {
            content: CellContent::Grapheme(GraphemeText::SPACE),
            style,
        }
    }
}

#[inline]
pub(crate) fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

/// Fast single-line painter for styled runs. When all runs are printable ASCII,
/// writes cells directly into `target[x..x + width]` with zero allocations;
/// otherwise delegates to `layout_text` to preserve exact grapheme, combining,
/// tab, and control-character sanitization semantics.
pub(crate) fn paint_single_line_runs(
    target: &mut [CellState],
    x: usize,
    width: usize,
    runs: &[(&str, CellStyle)],
) -> usize {
    let available = width.min(target.len().saturating_sub(x));
    if available == 0 {
        return 0;
    }
    if runs.iter().all(|(text, _)| is_printable_ascii(text)) {
        let mut col = 0;
        let dest = &mut target[x..x + available];
        for &(text, style) in runs {
            for &byte in text.as_bytes() {
                if col >= available {
                    return col;
                }
                dest[col] = CellState {
                    content: CellContent::Grapheme(GraphemeText::ascii(byte)),
                    style,
                };
                col += 1;
            }
        }
        return col;
    }
    let layout = layout_text(runs.iter().copied(), available, false, None);
    let painted = layout.rows[0].len().min(available);
    paint_row(&mut target[x..x + available], 0, &layout.rows[0][..painted]);
    painted
}

impl Default for CellState {
    fn default() -> Self {
        Self::blank(CellStyle::default())
    }
}

pub(crate) struct TextLayout {
    pub(crate) rows: Vec<Vec<CellState>>,
    pub(crate) cursor: (usize, usize),
}

/// A source grapheme boundary at a legal terminal caret position.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CaretStop {
    pub(crate) offset: usize,
    pub(crate) column: usize,
    pub(crate) row: usize,
}

pub(crate) fn draft_caret_stops(source: &str, width: usize) -> Vec<CaretStop> {
    let mut stops = Vec::new();
    layout_text_impl(
        [(source, CellStyle::default())],
        width.max(1),
        true,
        None,
        Some(&mut stops),
    );
    stops
}

/// One presentation boundary for all content. Source bytes remain untouched.
/// Tabs occupy four spaces; controls become replacement glyphs. Only multiline
/// layout treats CR/LF as row boundaries, and neither is ever painted as text.
pub(crate) fn layout_text<'a>(
    runs: impl IntoIterator<Item = (&'a str, CellStyle)>,
    width: usize,
    multiline: bool,
    cursor_offset: Option<usize>,
) -> TextLayout {
    layout_text_impl(runs, width, multiline, cursor_offset, None)
}

fn layout_text_impl<'a>(
    runs: impl IntoIterator<Item = (&'a str, CellStyle)>,
    width: usize,
    multiline: bool,
    cursor_offset: Option<usize>,
    mut caret_stops: Option<&mut Vec<CaretStop>>,
) -> TextLayout {
    // Navigation shares the same wrapping walk as paint, but does not allocate
    // painted cells. Regular rendering does not build a boundary map.
    let paint = caret_stops.is_none();
    let mut source = String::new();
    let mut styles = Vec::new();
    for (text, style) in runs {
        if !text.is_empty() {
            styles.push((source.len(), style));
            source.push_str(text);
        }
    }

    let mut text = String::new();
    let mut safe_styles = Vec::new();
    let mut safe_cursor = None;
    let mut source_to_safe = Vec::new();
    let mut boundaries = (!paint).then(|| {
        source
            .grapheme_indices(true)
            .map(|(offset, _)| offset)
            .peekable()
    });
    let mut style_index = 0;
    let mut chars = source.char_indices().peekable();
    while let Some((offset, character)) = chars.next() {
        if cursor_offset == Some(offset) {
            safe_cursor = Some(text.len());
        }
        if boundaries
            .as_mut()
            .is_some_and(|stops| stops.next_if_eq(&offset).is_some())
        {
            source_to_safe.push((text.len(), offset));
        }
        while style_index + 1 < styles.len() && styles[style_index + 1].0 <= offset {
            style_index += 1;
        }
        let style = styles[style_index].1;
        if safe_styles.last().map(|(_, previous)| *previous) != Some(style) {
            safe_styles.push((text.len(), style));
        }
        match character {
            '\r' | '\n' => {
                if character == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                    chars.next();
                }
                text.push(if multiline { '\n' } else { '\u{fffd}' });
            }
            '\t' => text.push_str("    "),
            control if control.is_control() => text.push('\u{fffd}'),
            printable => text.push(printable),
        }
    }
    if cursor_offset == Some(source.len()) {
        safe_cursor = Some(text.len());
    }
    if !paint {
        source_to_safe.push((text.len(), source.len()));
    }
    let mut pending = source_to_safe.into_iter().peekable();
    let mut map_carets = |through, column, row| {
        if let Some(stops) = caret_stops.as_deref_mut() {
            while let Some((_, offset)) = pending.next_if(|(safe, _)| *safe <= through) {
                stops.push(CaretStop {
                    offset,
                    column,
                    row,
                });
            }
        }
    };

    let mut result = TextLayout {
        rows: vec![Vec::new()],
        cursor: (0, 0),
    };
    if width == 0 {
        return result;
    }
    let mut column = 0;
    let mut row = 0;
    style_index = 0;
    for (offset, grapheme) in text.grapheme_indices(true) {
        while style_index + 1 < safe_styles.len() && safe_styles[style_index + 1].0 <= offset {
            style_index += 1;
        }
        let style = safe_styles[style_index].1;
        let after_grapheme = offset + grapheme.len();
        let cursor_inside_cluster =
            safe_cursor.is_some_and(|cursor| offset < cursor && cursor < after_grapheme);
        if grapheme == "\n" {
            map_carets(offset, column, row);
            if safe_cursor == Some(offset) {
                result.cursor = (column, row);
            }
            column = 0;
            row += 1;
            if paint {
                result.rows.push(Vec::new());
            }
            continue;
        }
        let mut grapheme_width = UnicodeWidthStr::width(grapheme);
        // A standalone combining/joining cluster needs a visible cell instead
        // of attaching to adjacent terminal content or silently disappearing.
        let grapheme = if grapheme_width == 0 || (multiline && grapheme_width > width) {
            grapheme_width = 1;
            "\u{fffd}"
        } else {
            grapheme
        };
        if column + grapheme_width > width {
            if !multiline {
                break;
            }
            column = 0;
            row += 1;
            if paint {
                result.rows.push(Vec::new());
            }
        }
        map_carets(offset, column, row);
        if safe_cursor == Some(offset) {
            result.cursor = (column, row);
        }
        if paint {
            result.rows[row].push(CellState {
                content: CellContent::Grapheme(grapheme.into()),
                style,
            });
            for _ in 1..grapheme_width {
                result.rows[row].push(CellState {
                    content: CellContent::Continuation,
                    style,
                });
            }
        }
        column += grapheme_width;
        // An explicit LF advances by itself. Keep the end-of-line caret in
        // the right padding rather than jumping it to column zero.
        if multiline && column == width && !text[after_grapheme..].starts_with('\n') {
            column = 0;
            row += 1;
            if paint {
                result.rows.push(Vec::new());
            }
        }
        // Replacing a source control can merge a following standalone mark
        // into its visible replacement. Keep that source boundary after the
        // painted cluster rather than losing the cursor mapping.
        if cursor_inside_cluster {
            result.cursor = (column, row);
        }
        map_carets(after_grapheme - 1, column, row);
    }
    map_carets(text.len(), column, row);
    if safe_cursor == Some(text.len()) {
        result.cursor = (column, row);
    }
    result
}

/// Copy a painted run into `target` starting at cell `x`.  The caller owns
/// the bounds: `x + cells.len()` must not exceed `target.len()` (panics
/// otherwise), so multi-cell runs are clipped through `runs`/`text` first.
pub(crate) fn paint_row(target: &mut [CellState], x: usize, cells: &[CellState]) {
    let end = x + cells.len();
    target[x..end].clone_from_slice(cells);
}

pub(crate) fn cluster_end(row: &[CellState], start: usize) -> usize {
    let mut end = start + 1;
    while end < row.len() && row[end].content == CellContent::Continuation {
        end += 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::{
        centered_island, draft_caret_stops, layout_text, CellState, CellStyle, GlyphTier, Rect,
        Surface,
    };
    use unicode_segmentation::UnicodeSegmentation;

    fn buffer(rows: usize, cols: usize) -> Vec<Vec<CellState>> {
        vec![vec![CellState::default(); cols]; rows]
    }

    fn style() -> CellStyle {
        CellStyle::default()
    }

    #[test]
    fn draft_hit_testing_and_paint_share_every_source_boundary() {
        for source in [
            "",
            "abcde\r\n\r\né",
            "ab界👩\u{200d}💻e\u{301}\nlast",
            "ab\t\u{301}\x1b\u{301}x",
            "\u{301}\u{200d}\n",
        ] {
            let offsets: Vec<_> = source
                .grapheme_indices(true)
                .map(|(offset, _)| offset)
                .chain(std::iter::once(source.len()))
                .collect();
            for width in [1, 2, 5, 15] {
                let stops = draft_caret_stops(source, width);
                assert_eq!(
                    stops.iter().map(|stop| stop.offset).collect::<Vec<_>>(),
                    offsets
                );
                for stop in stops {
                    let painted = layout_text([(source, style())], width, true, Some(stop.offset));
                    assert_eq!(
                        (stop.column, stop.row),
                        painted.cursor,
                        "{source:?} at width {width}"
                    );
                    assert!(stop.row < painted.rows.len());
                }
            }
        }
    }

    #[test]
    fn full_row_before_newline_has_an_end_caret_but_no_empty_wrap() {
        let source = "界界\nnext";
        let painted = layout_text([(source, style())], 4, true, Some("界界".len()));
        assert_eq!(painted.cursor, (4, 0));
        assert_eq!(painted.rows[1].len(), 4);
        assert!(painted.rows[2].is_empty()); // The exact-width end caret alone.
        let replacement = layout_text([("\u{301}\u{200d}\nx", style())], 1, true, Some(5));
        assert_eq!(replacement.cursor, (1, 0));
        assert_eq!(replacement.rows[1].len(), 1);
    }

    #[test]
    fn seam_clips_to_surface_and_never_panics_offscreen() {
        let mut cells = buffer(5, 10);
        {
            let mut surface = Surface::new(&mut cells, 10, GlyphTier::UnicodeSafe);
            // Seam above the surface and below it: neither may panic or paint.
            surface.seam(Rect::new(0, 9, 10, 1), 9, style());
            surface.seam(Rect::new(0, 2, 10, 1), 9, style());
        }
        assert!(cells.iter().all(|row| row
            .iter()
            .all(|cell| { cell.content == super::CellContent::Grapheme(" ".into()) })));

        let mut cells = buffer(5, 10);
        {
            let mut surface = Surface::new(&mut cells, 10, GlyphTier::UnicodeSafe);
            // A seam wider than the surface paints only the visible width.
            surface.seam(Rect::new(0, 2, usize::MAX, 2), 3, style());
        }
        let painted: String = cells[3]
            .iter()
            .map(|cell| match &cell.content {
                super::CellContent::Grapheme(text) => text.as_str(),
                super::CellContent::Continuation => "",
            })
            .collect::<String>();
        assert_eq!(painted, "──────────");
    }

    #[test]
    fn seam_paints_only_the_clamped_width() {
        let mut cells = buffer(3, 10);
        {
            let mut surface = Surface::new(&mut cells, 10, GlyphTier::Ascii);
            surface.seam(Rect::new(8, 0, 20, 1), 0, style());
        }
        assert_eq!(
            cells[0][0].content,
            super::CellContent::Grapheme(" ".into())
        );
        assert_eq!(
            cells[0][8].content,
            super::CellContent::Grapheme("-".into())
        );
        assert_eq!(
            cells[0][9].content,
            super::CellContent::Grapheme("-".into())
        );
    }

    #[test]
    fn rail_clips_x_past_width_and_y_past_height() {
        let mut cells = buffer(4, 6);
        {
            let mut surface = Surface::new(&mut cells, 6, GlyphTier::Ascii);
            surface.rail(9, 1, 10, style());
        }
        // No cell may be written at x=9 (clipped), and y=1..4 remain blank.
        assert!(cells.iter().all(|row| row
            .iter()
            .all(|cell| { cell.content == super::CellContent::Grapheme(" ".into()) })));
    }

    #[test]
    fn centered_island_respects_terminus_for_huge_dimensions() {
        let island = centered_island(usize::MAX, usize::MAX, 80, 20, 0).unwrap();
        assert_eq!(island.w, 80);
        assert_eq!(island.h, 20);
        assert_eq!(island.x, (usize::MAX - 80) / 2);
        assert_eq!(island.y, (usize::MAX - 20) / 2);
    }

    #[test]
    fn centered_island_declines_unreadable_panels() {
        assert_eq!(centered_island(23, 20, 40, 10, 0), None);
        assert_eq!(centered_island(80, 7, 40, 10, 0), None);
    }

    #[test]
    fn fill_and_runs_paint_only_the_available_cells_in_ragged_rows() {
        let mut cells = vec![vec![CellState::default(); 4], Vec::new()];
        let fill_style = CellStyle {
            bold: true,
            ..style()
        };
        {
            let mut surface = Surface::new(&mut cells, 10, GlyphTier::Ascii);
            surface.fill(Rect::new(1, 0, 10, 2), fill_style);
            assert_eq!(surface.text(2, 0, 10, "abc", style()), 2);
            assert_eq!(surface.text(2, 1, 10, "abc", style()), 0);
        }
        assert_eq!(cells[0][0], CellState::default());
        assert_eq!(cells[0][1], CellState::blank(fill_style));
        assert_eq!(
            cells[0][2].content,
            super::CellContent::Grapheme("a".into())
        );
        assert_eq!(
            cells[0][3].content,
            super::CellContent::Grapheme("b".into())
        );
        assert_eq!(cells[0].len(), 4);
        assert!(cells[1].is_empty());
    }
}

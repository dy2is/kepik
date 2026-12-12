use crate::surface::{draft_caret_stops, CaretStop, Rect};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const DRAFT_ROWS: usize = 2;

/// The painted panel and its editable rows, in live terminal coordinates.
pub(crate) struct ComposerGeometry {
    pub(crate) panel: Rect,
    pub(crate) text: Rect,
}

impl ComposerGeometry {
    pub(crate) fn for_size(cols: u16, rows: u16) -> Self {
        let (x, width) = crate::state::dock_bounds(usize::from(cols));
        let y = crate::state::field_end_for_height(usize::from(rows));
        Self {
            panel: Rect::new(x, y, width, crate::state::DOCK_PANEL_ROWS),
            // The left rail and its padding use two cells; the right gutter
            // uses one and can hold the caret at a full line's end.
            text: Rect::new(x + 2, y + 1, width.saturating_sub(3), DRAFT_ROWS),
        }
    }

    pub(crate) fn contains(&self, x: usize, y: usize) -> bool {
        (self.panel.x..self.panel.right()).contains(&x)
            && (self.panel.y..self.panel.bottom()).contains(&y)
    }

    pub(crate) fn text_cell_at(&self, x: usize, y: usize) -> Option<(usize, usize)> {
        (self.contains(x, y) && (self.text.y..self.text.bottom()).contains(&y))
            .then(|| (x.saturating_sub(self.text.x), y - self.text.y))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum DraftDirection {
    Up,
    Down,
}

impl DraftDirection {
    fn adjacent(self, row: usize, row_count: usize) -> Option<usize> {
        match self {
            Self::Up => row.checked_sub(1),
            Self::Down => (row + 1 < row_count).then_some(row + 1),
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) enum DraftVerticalMove {
    Moved,
    Edge,
    SingleRow,
}

#[derive(Clone, Copy, Debug)]
struct DraftViewport {
    width: usize,
    first_row: usize,
    parked: bool,
}

/// Editable composer text with a cursor that always lands on a grapheme boundary.
#[derive(Clone, Debug, Default)]
pub struct ComposerDraft {
    text: String,
    cursor: usize,
    viewport: Option<DraftViewport>,
    preferred_column: Option<(usize, usize)>,
}

// Presentation state is not part of an edit or the prompt's identity.
impl PartialEq for ComposerDraft {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.cursor == other.cursor
    }
}

impl Eq for ComposerDraft {}

struct DraftStops {
    stops: Vec<CaretStop>,
    cursor: CaretStop,
}

impl DraftStops {
    fn new(draft: &ComposerDraft, width: usize) -> Self {
        let stops = draft_caret_stops(&draft.text, width);
        let index = stops
            .binary_search_by_key(&draft.cursor, |stop| stop.offset)
            .expect("the draft caret is a source grapheme boundary");
        let cursor = stops[index];
        Self { stops, cursor }
    }

    fn row_count(&self) -> usize {
        self.stops.last().map_or(1, |stop| stop.row + 1)
    }

    fn nearest(&self, row: usize, column: usize) -> Option<CaretStop> {
        let first = self.stops.partition_point(|stop| stop.row < row);
        let last = self.stops.partition_point(|stop| stop.row <= row);
        self.stops[first..last]
            .iter()
            .copied()
            // Prefer the leading edge when a click is halfway across a wide
            // grapheme. If control sanitization aliases two source boundaries
            // to one cell, prefer the boundary after the whole painted cluster.
            .min_by_key(|stop| {
                (
                    stop.column.abs_diff(column),
                    stop.column,
                    std::cmp::Reverse(stop.offset),
                )
            })
    }
}

/// The outcome of inserting a bracketed paste into a [`ComposerDraft`].
///
/// A paste is untrusted input and may carry an unbounded payload, so the
/// composer retains only a bounded prefix. `truncated` is the honest fact a
/// surface needs: it is true exactly when some of the pasted characters were
/// not retained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteOutcome {
    /// Characters from the paste that reached the draft.
    pub retained_chars: usize,
    /// Whether the paste carried characters beyond the composer's bound.
    pub truncated: bool,
}

impl PasteOutcome {
    /// A ready-to-show notice when the paste was cut, or `None` when the whole
    /// payload was retained. The notice names the bound so truncation is never
    /// silent.
    pub fn truncation_notice(&self) -> Option<String> {
        self.truncated.then(|| {
            format!(
                "paste truncated: kept {} characters (limit {}); the rest was not inserted",
                self.retained_chars,
                ComposerDraft::MAX_PASTE_CHARS
            )
        })
    }
}

impl ComposerDraft {
    /// The largest draft, in characters, that a bracketed paste may leave
    /// behind.
    ///
    /// A paste is untrusted input: one event can carry an unbounded payload,
    /// and inserting all of it would grow the draft, its undo snapshots and
    /// every render pass over it without limit. A paste therefore retains only
    /// the leading prefix that fits under this bound and reports the omission
    /// through [`PasteOutcome`]. 100,000 characters is far more than a real
    /// prompt (about 100 KiB of ASCII, at most 400 KiB of UTF-8), yet small
    /// enough to render and copy safely.
    pub const MAX_PASTE_CHARS: usize = 100_000;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether the draft has no non-whitespace text to submit.
    pub fn is_blank(&self) -> bool {
        is_blank_prompt(&self.text)
    }

    /// The cursor's byte offset. It is always a valid grapheme boundary.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.viewport = None;
        self.preferred_column = None;
    }

    pub fn into_string(self) -> String {
        self.text
    }

    pub fn insert_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }

        self.reveal_caret();
        self.text.insert_str(self.cursor, text);
        let intended_cursor = self.cursor + text.len();
        // Inserted joiners or combining marks can merge graphemes across the
        // insertion point. Advance to the next whole boundary in that case.
        self.cursor = self.boundary_at_or_after(intended_cursor);
    }

    /// Insert a bracketed paste at the cursor, bounded by
    /// [`Self::MAX_PASTE_CHARS`].
    ///
    /// The retained text is always the leading prefix of the pasted payload,
    /// so newlines and tabs survive verbatim and the cut lands on a UTF-8
    /// character boundary, never inside a character. A paste that fits under
    /// the bound, including one exactly at it, behaves exactly like
    /// [`Self::insert_str`]. The returned outcome reports how many characters
    /// were retained and whether any were dropped.
    pub fn insert_paste(&mut self, text: &str) -> PasteOutcome {
        if text.is_empty() {
            return PasteOutcome {
                retained_chars: 0,
                truncated: false,
            };
        }

        let room = Self::MAX_PASTE_CHARS.saturating_sub(self.text.chars().count());
        // `nth(room)` returns the byte offset of the character at index `room`,
        // so the slice before it holds exactly `room` whole characters.
        let retained = match text.char_indices().nth(room) {
            Some((cut, _)) => &text[..cut],
            None => text,
        };
        let truncated = retained.len() != text.len();
        self.insert_str(retained);
        PasteOutcome {
            retained_chars: retained.chars().count(),
            truncated,
        }
    }

    pub fn backspace(&mut self) -> bool {
        self.reveal_caret();
        let Some(start) = self.previous_boundary(self.cursor) else {
            return false;
        };
        self.text.replace_range(start..self.cursor, "");
        self.cursor = self.boundary_at_or_before(start);
        true
    }

    pub fn delete(&mut self) -> bool {
        self.reveal_caret();
        let Some(end) = self.next_boundary(self.cursor) else {
            return false;
        };
        self.text.replace_range(self.cursor..end, "");
        self.cursor = self.boundary_at_or_before(self.cursor);
        true
    }

    pub fn move_left(&mut self) -> bool {
        self.reveal_caret();
        let Some(cursor) = self.previous_boundary(self.cursor) else {
            return false;
        };
        self.cursor = cursor;
        true
    }

    pub fn move_right(&mut self) -> bool {
        self.reveal_caret();
        let Some(cursor) = self.next_boundary(self.cursor) else {
            return false;
        };
        self.cursor = cursor;
        true
    }

    /// Move to the start of the logical line containing the cursor.
    pub fn move_home(&mut self) -> bool {
        self.reveal_caret();
        let cursor = self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);
        if self.cursor == cursor {
            return false;
        }
        self.cursor = cursor;
        true
    }

    /// Move to the end of the logical line containing the cursor.
    pub fn move_end(&mut self) -> bool {
        self.reveal_caret();
        let cursor = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |newline| {
                let newline = self.cursor + newline;
                // CRLF is one grapheme; End belongs before its CR, not between
                // its two bytes.
                newline - usize::from(self.text[..newline].ends_with('\r'))
            });
        if self.cursor == cursor {
            return false;
        }
        self.cursor = cursor;
        true
    }

    /// Move to the start of the preceding word. Punctuation and whitespace are
    /// separators; letters, numbers, and underscores make up words.
    pub fn move_word_left(&mut self) -> bool {
        self.reveal_caret();
        let original = self.cursor;
        // The prefix ends on a grapheme boundary. Walk it once from the
        // cursor instead of scanning from the start for every step.
        let mut in_word = false;
        for (start, grapheme) in self.text[..original].grapheme_indices(true).rev() {
            let word = is_word_grapheme(grapheme);
            if in_word && !word {
                break;
            }
            in_word = word;
            self.cursor = start;
        }
        self.cursor != original
    }

    /// Move to the start of the following word. Punctuation and whitespace are
    /// separators; letters, numbers, and underscores make up words.
    pub fn move_word_right(&mut self) -> bool {
        self.reveal_caret();
        let original = self.cursor;
        let mut past_word = false;
        for grapheme in self.text[original..].graphemes(true) {
            let word = is_word_grapheme(grapheme);
            if past_word && word {
                break;
            }
            past_word = !word;
            self.cursor += grapheme.len();
        }
        self.cursor != original
    }

    fn reveal_caret(&mut self) {
        self.preferred_column = None;
        if let Some(viewport) = &mut self.viewport {
            viewport.parked = false;
        }
    }

    pub(crate) fn visible_rows(
        &self,
        width: usize,
        row_count: usize,
        cursor_row: usize,
    ) -> std::ops::Range<usize> {
        let end = row_count.saturating_sub(DRAFT_ROWS);
        let viewport = self.viewport.filter(|view| view.width == width);
        let first = viewport
            .map_or_else(
                || cursor_row.saturating_sub(DRAFT_ROWS - 1),
                |view| view.first_row,
            )
            .min(end);
        let first = if viewport.is_some_and(|view| view.parked) {
            first
        } else {
            first.clamp(
                cursor_row.saturating_sub(DRAFT_ROWS - 1),
                cursor_row.min(end),
            )
        };
        first..first + DRAFT_ROWS
    }

    fn anchor_view(&mut self, width: usize, first_row: usize, parked: bool) {
        self.viewport = Some(DraftViewport {
            width,
            first_row,
            parked,
        });
    }

    pub(crate) fn move_vertical(
        &mut self,
        width: usize,
        direction: DraftDirection,
    ) -> DraftVerticalMove {
        if self.is_empty() {
            return DraftVerticalMove::SingleRow;
        }
        let layout = DraftStops::new(self, width);
        let row_count = layout.row_count();
        if row_count == 1 {
            return DraftVerticalMove::SingleRow;
        }
        let first = self.visible_rows(width, row_count, layout.cursor.row).start;
        let column = self
            .preferred_column
            .filter(|(w, _)| *w == width)
            .map_or(layout.cursor.column, |(_, column)| column);
        let target = direction
            .adjacent(layout.cursor.row, row_count)
            .and_then(|row| layout.nearest(row, column));
        let row = target.map_or(layout.cursor.row, |stop| stop.row);
        let top = first.clamp(
            row.saturating_sub(DRAFT_ROWS - 1),
            row.min(row_count - DRAFT_ROWS),
        );
        self.anchor_view(width, top, false);
        if let Some(stop) = target {
            self.cursor = stop.offset;
            self.preferred_column = Some((width, column));
            DraftVerticalMove::Moved
        } else {
            DraftVerticalMove::Edge
        }
    }

    pub(crate) fn scroll_draft(&mut self, width: usize, direction: DraftDirection) {
        if self.is_empty() {
            return;
        }
        let layout = DraftStops::new(self, width);
        let row_count = layout.row_count();
        let first = self.visible_rows(width, row_count, layout.cursor.row).start;
        if let Some(next) = direction.adjacent(first, row_count.saturating_sub(DRAFT_ROWS) + 1) {
            self.anchor_view(width, next, true);
        }
    }

    pub(crate) fn click_draft(&mut self, width: usize, column: usize, visible_row: usize) {
        let layout = DraftStops::new(self, width);
        let rows = self.visible_rows(width, layout.row_count(), layout.cursor.row);
        let row = rows.start + visible_row;
        let stop = if row < layout.row_count() {
            layout.nearest(row, column)
        } else {
            layout.stops.last().copied()
        };
        if let Some(stop) = stop {
            self.cursor = stop.offset;
            self.preferred_column = None;
            self.anchor_view(width, rows.start, false);
        }
    }

    /// Return the zero-based `(column, row)` of the cursor in a field of the
    /// given cell width. Newlines start a new row and wide graphemes use their
    /// terminal cell width. A full final cell wraps to the next row.
    pub fn cursor_cell_position(&self, width: usize) -> (usize, usize) {
        let width = width.max(1);
        let mut column: usize = 0;
        let mut row: usize = 0;

        for grapheme in self.text[..self.cursor].graphemes(true) {
            if matches!(grapheme, "\n" | "\r\n") {
                column = 0;
                row += 1;
                continue;
            }

            let grapheme_width = UnicodeWidthStr::width(grapheme);
            if grapheme_width == 0 {
                continue;
            }
            if column > 0 && column.saturating_add(grapheme_width) > width {
                column = 0;
                row += 1;
            }
            column = column.saturating_add(grapheme_width);
            if column >= width {
                column = 0;
                row += 1;
            }
        }

        (column, row)
    }

    fn previous_boundary(&self, cursor: usize) -> Option<usize> {
        self.text
            .grapheme_indices(true)
            .map(|(start, _)| start)
            .take_while(|start| *start < cursor)
            .last()
    }

    fn next_boundary(&self, cursor: usize) -> Option<usize> {
        self.grapheme_after(cursor).map(|(end, _)| end)
    }

    fn boundary_at_or_before(&self, cursor: usize) -> usize {
        if cursor >= self.text.len()
            || self
                .text
                .grapheme_indices(true)
                .any(|(start, _)| start == cursor)
        {
            return cursor.min(self.text.len());
        }

        self.text
            .grapheme_indices(true)
            .map(|(start, _)| start)
            .take_while(|start| *start <= cursor)
            .last()
            .unwrap_or(0)
    }

    fn boundary_at_or_after(&self, cursor: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(start, _)| start)
            .find(|start| *start >= cursor)
            .unwrap_or(self.text.len())
    }

    fn grapheme_after(&self, cursor: usize) -> Option<(usize, &str)> {
        self.text[cursor..]
            .graphemes(true)
            .next()
            .map(|grapheme| (cursor + grapheme.len(), grapheme))
    }
}

impl From<String> for ComposerDraft {
    fn from(text: String) -> Self {
        let cursor = text.len();
        Self {
            text,
            cursor,
            ..Self::default()
        }
    }
}

impl From<&str> for ComposerDraft {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

/// Bounded history of prompts that were confirmed accepted by the daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptHistory {
    entries: std::collections::VecDeque<String>,
    navigation: Option<PromptNavigation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PromptNavigation {
    index: usize,
    draft: ComposerDraft,
}

impl PromptHistory {
    pub const MAX_ENTRIES: usize = 100;

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn is_navigating(&self) -> bool {
        self.navigation.is_some()
    }

    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    /// Record an accepted prompt. Consecutive duplicates are intentionally
    /// collapsed, while non-consecutive repeats remain useful history entries.
    pub fn record(&mut self, prompt: impl Into<String>) {
        let prompt = prompt.into();
        if is_blank_prompt(&prompt) {
            return;
        }
        self.navigation = None;
        if self.entries.back().is_some_and(|last| last == &prompt) {
            return;
        }
        self.entries.push_back(prompt);
        while self.entries.len() > Self::MAX_ENTRIES {
            self.entries.pop_front();
        }
    }

    pub fn navigate_up(&mut self, draft: &mut ComposerDraft) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let navigation = self.navigation.get_or_insert_with(|| PromptNavigation {
            index: self.entries.len(),
            draft: draft.clone(),
        });
        if navigation.index == 0 {
            return false;
        }
        navigation.index -= 1;
        *draft = ComposerDraft::from(self.entries[navigation.index].clone());
        true
    }

    pub fn navigate_down(&mut self, draft: &mut ComposerDraft) -> bool {
        let Some(navigation) = self.navigation.as_mut() else {
            return false;
        };
        if navigation.index + 1 < self.entries.len() {
            navigation.index += 1;
            *draft = ComposerDraft::from(self.entries[navigation.index].clone());
        } else {
            *draft = navigation.draft.clone();
            self.navigation = None;
        }
        true
    }

    /// Editing, including a clear, leaves history navigation mode.
    pub fn editing(&mut self) {
        self.navigation = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    InsertChar,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EditEntry {
    before: ComposerDraft,
    after: ComposerDraft,
    kind: EditKind,
}

/// Exact text-and-cursor undo/redo for composer edits. Cursor movement itself
/// is not an edit, but each edit snapshot includes the cursor position.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposerEditHistory {
    undo: Vec<EditEntry>,
    redo: Vec<EditEntry>,
}

impl ComposerEditHistory {
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn apply<F>(&mut self, draft: &mut ComposerDraft, kind: EditKind, edit: F) -> bool
    where
        F: FnOnce(&mut ComposerDraft),
    {
        let before = draft.clone();
        edit(draft);
        if *draft == before {
            return false;
        }
        let after = draft.clone();
        self.redo.clear();
        if kind == EditKind::InsertChar
            && self
                .undo
                .last()
                .is_some_and(|entry| entry.kind == EditKind::InsertChar && entry.after == before)
        {
            if let Some(entry) = self.undo.last_mut() {
                entry.after = after;
            }
        } else {
            self.undo.push(EditEntry {
                before,
                after,
                kind,
            });
        }
        true
    }

    pub fn insert_char(&mut self, draft: &mut ComposerDraft, character: char) -> bool {
        self.apply(draft, EditKind::InsertChar, |draft| {
            draft.insert_str(&character.to_string())
        })
    }

    pub fn insert_str(&mut self, draft: &mut ComposerDraft, text: &str) -> bool {
        self.apply(draft, EditKind::Other, |draft| draft.insert_str(text))
    }

    /// Bounded paste insertion that participates in undo/redo.
    ///
    /// The outcome is the paste-policy fact, not undo state: undo restores the
    /// exact pre-paste draft, while the truncation report belongs to the event
    /// that produced the draft.
    pub fn insert_paste(&mut self, draft: &mut ComposerDraft, text: &str) -> PasteOutcome {
        let mut outcome = PasteOutcome {
            retained_chars: 0,
            truncated: false,
        };
        self.apply(draft, EditKind::Other, |draft| {
            outcome = draft.insert_paste(text);
        });
        outcome
    }

    pub fn backspace(&mut self, draft: &mut ComposerDraft) -> bool {
        self.apply(draft, EditKind::Other, |draft| {
            let _ = draft.backspace();
        })
    }

    pub fn delete(&mut self, draft: &mut ComposerDraft) -> bool {
        self.apply(draft, EditKind::Other, |draft| {
            let _ = draft.delete();
        })
    }

    pub fn clear_draft(&mut self, draft: &mut ComposerDraft) -> bool {
        self.apply(draft, EditKind::Other, ComposerDraft::clear)
    }

    pub fn undo(&mut self, draft: &mut ComposerDraft) -> bool {
        let Some(entry) = self.undo.pop() else {
            return false;
        };
        *draft = entry.before.clone();
        draft.reveal_caret();
        self.redo.push(entry);
        true
    }

    pub fn redo(&mut self, draft: &mut ComposerDraft) -> bool {
        let Some(entry) = self.redo.pop() else {
            return false;
        };
        *draft = entry.after.clone();
        draft.reveal_caret();
        self.undo.push(entry);
        true
    }
}

fn is_blank_prompt(text: &str) -> bool {
    text.trim().is_empty()
}

fn is_word_grapheme(grapheme: &str) -> bool {
    grapheme
        .chars()
        .any(|character| character.is_alphanumeric() || character == '_')
}

#[cfg(test)]
mod tests {
    use super::{
        ComposerDraft, ComposerEditHistory, DraftDirection, DraftStops, DraftVerticalMove,
        PasteOutcome, PromptHistory,
    };

    #[test]
    fn cursor_and_edits_respect_combining_and_zwj_graphemes() {
        let mut draft = ComposerDraft::new();
        draft.insert_str("a\u{301}👩\u{200d}💻");
        assert_eq!(draft.as_str(), "a\u{301}👩\u{200d}💻");
        assert_eq!(draft.cursor(), "a\u{301}👩\u{200d}💻".len());

        assert!(draft.move_left());
        assert_eq!(draft.cursor(), "a\u{301}".len());
        assert!(draft.backspace());
        assert_eq!(draft.as_str(), "👩\u{200d}💻");
        assert_eq!(draft.cursor(), 0);
        assert!(draft.delete());
        assert!(draft.is_empty());

        let mut joined = ComposerDraft::from("👩👧");
        assert!(joined.move_left());
        joined.insert_str("\u{200d}");
        assert_eq!(joined.as_str(), "👩\u{200d}👧");
        assert_eq!(joined.cursor(), joined.as_str().len());
        assert!(joined.backspace());
        assert!(joined.is_empty());
    }

    #[test]
    fn home_end_and_cell_positions_handle_multiline_unicode_text() {
        let mut draft = ComposerDraft::from("one\ntwo\nthree");
        assert!(draft.move_home());
        assert_eq!(&draft.as_str()[draft.cursor()..], "three");
        assert!(draft.move_end());
        assert_eq!(draft.cursor(), draft.as_str().len());

        let position = ComposerDraft::from("ab界\ne\u{301}").cursor_cell_position(3);
        assert_eq!(position, (1, 2));
    }

    #[test]
    fn vertical_draft_motion_wraps_and_restores_the_preferred_column() {
        use DraftDirection::{Down, Up};
        use DraftVerticalMove::{Edge, Moved};

        let width = 5;
        let mut draft = ComposerDraft::from("abcdeFGHIJ\nx\nklmnop");
        for _ in 0..4 {
            draft.scroll_draft(width, Up);
        }
        draft.click_draft(width, 3, 0);
        assert_eq!(draft.cursor(), 3);
        assert!(draft.move_vertical(width, Up) == Edge);
        assert!(draft.move_vertical(width, Down) == Moved);
        assert_eq!(draft.cursor(), 8);
        assert!(draft.move_vertical(width, Down) == Moved);
        assert_eq!(draft.cursor(), "abcdeFGHIJ\nx".len());
        assert!(draft.move_vertical(width, Down) == Moved);
        assert_eq!(draft.cursor(), "abcdeFGHIJ\nx\nklm".len());
        assert!(draft.move_vertical(width, Up) == Moved);
        assert!(draft.move_vertical(width, Up) == Moved);
        assert_eq!(draft.cursor(), 8);

        // Horizontal motion establishes a new preferred column, even when the
        // next move visits a line that is shorter than either goal.
        assert!(draft.move_left());
        assert!(draft.move_vertical(width, Down) == Moved);
        assert!(draft.move_vertical(width, Down) == Moved);
        assert_eq!(draft.cursor(), "abcdeFGHIJ\nx\nkl".len());
    }

    #[test]
    fn draft_wheel_keeps_caret_parked_and_click_uses_the_scrolled_rows() {
        use DraftDirection::{Down, Up};

        let width = 24;
        let source = "start\n界e\u{301}👩\u{200d}💻 end\nthird\nfourth";
        let mut draft = ComposerDraft::from(source);
        for _ in 0..3 {
            draft.scroll_draft(width, Up);
        }
        assert_eq!(draft.cursor(), source.len());
        assert_eq!(draft.visible_rows(width, 4, 3), 0..2);
        assert_eq!(draft.visible_rows(width - 1, 4, 3), 2..4);
        draft.scroll_draft(width, Down);
        assert_eq!(draft.visible_rows(width, 4, 3), 1..3);
        draft.scroll_draft(width, Up);
        // The second cell of 界 is a tie: place the caret at its lead.
        draft.click_draft(width, 1, 1);
        assert_eq!(draft.cursor(), "start\n".len());
        // Just after the combining grapheme, before the joined emoji.
        draft.click_draft(width, 3, 1);
        assert_eq!(draft.cursor(), "start\n界e\u{301}".len());
        draft.insert_str("!");
        assert_eq!(
            draft.as_str(),
            "start\n界e\u{301}!👩\u{200d}💻 end\nthird\nfourth"
        );
        assert_eq!(draft.visible_rows(width, 4, 1), 0..2);
        draft.click_draft(width, 20, 0);
        assert_eq!(draft.cursor(), "start".len());

        draft.scroll_draft(width, Down);
        draft.move_left();
        let caret = DraftStops::new(&draft, width).cursor;
        assert!(draft.visible_rows(width, 4, caret.row).contains(&caret.row));

        let mut short = ComposerDraft::from("short");
        short.click_draft(width, 0, 1);
        assert_eq!(short.cursor(), "short".len());
    }

    #[test]
    fn word_movement_skips_punctuation_and_uses_unicode_letters() {
        let mut draft = ComposerDraft::from("alpha, βeta  gamma");
        draft.move_home();
        assert!(draft.move_word_right());
        assert_eq!(&draft.as_str()[draft.cursor()..], "βeta  gamma");
        assert!(draft.move_word_right());
        assert_eq!(&draft.as_str()[draft.cursor()..], "gamma");
        assert!(draft.move_word_left());
        assert_eq!(&draft.as_str()[draft.cursor()..], "βeta  gamma");
        assert!(draft.move_word_left());
        assert_eq!(draft.cursor(), 0);
    }

    #[test]
    fn prompt_history_is_bounded_deduped_and_restores_draft() {
        let mut history = PromptHistory::default();
        history.record("one");
        history.record("one");
        history.record("two");
        assert_eq!(history.entries().collect::<Vec<_>>(), vec!["one", "two"]);
        let mut draft = ComposerDraft::from("draft");
        assert!(history.navigate_up(&mut draft));
        assert_eq!(draft.as_str(), "two");
        assert!(history.navigate_up(&mut draft));
        assert_eq!(draft.as_str(), "one");
        assert!(history.navigate_down(&mut draft));
        assert_eq!(draft.as_str(), "two");
        assert!(history.navigate_down(&mut draft));
        assert_eq!(draft.as_str(), "draft");
        for i in 0..101 {
            history.record(format!("{i}"));
        }
        assert_eq!(history.len(), PromptHistory::MAX_ENTRIES);
        assert_eq!(history.entries().next(), Some("1"));
    }

    #[test]
    fn edit_history_restores_exact_cursor_and_zwj_text() {
        let mut edits = ComposerEditHistory::default();
        let mut draft = ComposerDraft::new();
        edits.insert_str(&mut draft, "a\u{301}👩\u{200d}💻");
        let end = draft.cursor();
        assert!(edits.undo(&mut draft));
        assert!(draft.is_empty());
        assert_eq!(draft.cursor(), 0);
        assert!(edits.redo(&mut draft));
        assert_eq!(draft.cursor(), end);
        assert_eq!(draft.as_str(), "a\u{301}👩\u{200d}💻");
        assert!(edits.backspace(&mut draft));
        assert!(edits.undo(&mut draft));
        assert_eq!(draft.cursor(), end);
        assert_eq!(draft.as_str(), "a\u{301}👩\u{200d}💻");
    }

    #[test]
    fn insertion_backspace_and_delete_preserve_exact_text() {
        let mut draft = ComposerDraft::from("ac");
        draft.move_home();
        draft.move_right();
        draft.insert_str("b\n🦀");
        assert_eq!(draft.as_str(), "ab\n🦀c");
        assert!(draft.delete());
        assert_eq!(draft.as_str(), "ab\n🦀");
        assert!(draft.backspace());
        assert_eq!(draft.as_str(), "ab\n");
        assert_eq!(draft.into_string(), "ab\n");
    }

    #[test]
    fn small_and_empty_pastes_behave_exactly_like_a_plain_insert() {
        let mut draft = ComposerDraft::from("head");
        assert_eq!(
            draft.insert_paste(""),
            PasteOutcome {
                retained_chars: 0,
                truncated: false,
            }
        );
        assert_eq!(draft.as_str(), "head");

        let text = " one\ntwo\tthree";
        let outcome = draft.insert_paste(text);
        assert_eq!(
            outcome,
            PasteOutcome {
                retained_chars: text.chars().count(),
                truncated: false,
            }
        );
        assert_eq!(outcome.truncation_notice(), None);
        assert_eq!(draft.as_str(), "head one\ntwo\tthree");
        assert_eq!(draft.cursor(), draft.as_str().len());
    }

    #[test]
    fn paste_exactly_at_the_bound_is_retained_whole() {
        let text = "a".repeat(ComposerDraft::MAX_PASTE_CHARS);
        let mut draft = ComposerDraft::new();
        let outcome = draft.insert_paste(&text);
        assert!(!outcome.truncated);
        assert_eq!(outcome.retained_chars, ComposerDraft::MAX_PASTE_CHARS);
        assert_eq!(
            draft.as_str().chars().count(),
            ComposerDraft::MAX_PASTE_CHARS
        );
        assert_eq!(draft.as_str(), text);
    }

    #[test]
    fn oversized_paste_is_bounded_on_a_char_boundary() {
        let mut text = "界".repeat(ComposerDraft::MAX_PASTE_CHARS);
        text.push_str("🦀tail");
        let mut draft = ComposerDraft::new();
        let outcome = draft.insert_paste(&text);
        assert!(outcome.truncated);
        assert_eq!(outcome.retained_chars, ComposerDraft::MAX_PASTE_CHARS);
        assert_eq!(
            draft.as_str(),
            "界".repeat(ComposerDraft::MAX_PASTE_CHARS),
            "retained text is the exact leading prefix"
        );
        assert!(draft.as_str().is_char_boundary(draft.cursor()));
        assert_eq!(draft.cursor(), draft.as_str().len());
        let notice = outcome.truncation_notice().unwrap();
        assert!(notice.contains("paste truncated"));
        assert!(notice.contains(&ComposerDraft::MAX_PASTE_CHARS.to_string()));
    }

    #[test]
    fn mixed_utf8_paste_never_splits_a_character_or_panics() {
        // One character in the draft shifts the cut between a base character
        // and its combining mark: the mark is dropped whole, never split.
        let mut draft = ComposerDraft::from("x");
        let text = "e\u{301}".repeat(ComposerDraft::MAX_PASTE_CHARS);
        let outcome = draft.insert_paste(&text);
        assert!(outcome.truncated);
        assert_eq!(outcome.retained_chars, ComposerDraft::MAX_PASTE_CHARS - 1);
        assert_eq!(
            draft.as_str().chars().count(),
            ComposerDraft::MAX_PASTE_CHARS
        );
        assert!(draft.as_str().ends_with('e'));
        assert!(!draft.as_str().ends_with('\u{301}'));
        assert!(draft.as_str().is_char_boundary(draft.cursor()));
        assert_eq!(draft.cursor(), draft.as_str().len());

        // A mixed-width payload cut at the bound keeps whole characters only.
        let text = "a界🦀é".repeat(ComposerDraft::MAX_PASTE_CHARS / 4 + 10);
        let mut draft = ComposerDraft::new();
        let outcome = draft.insert_paste(&text);
        assert!(outcome.truncated);
        assert_eq!(outcome.retained_chars, ComposerDraft::MAX_PASTE_CHARS);
        let expected: String = text.chars().take(ComposerDraft::MAX_PASTE_CHARS).collect();
        assert_eq!(draft.as_str(), expected);
        assert!(draft.as_str().is_char_boundary(draft.cursor()));
    }

    #[test]
    fn multi_line_paste_preserves_newlines_and_tabs_within_the_bound() {
        let text = "row\tvalue\n".repeat(20_000);
        let mut draft = ComposerDraft::new();
        let outcome = draft.insert_paste(&text);
        assert!(outcome.truncated);
        assert_eq!(outcome.retained_chars, ComposerDraft::MAX_PASTE_CHARS);
        assert_eq!(
            draft.as_str().chars().count(),
            ComposerDraft::MAX_PASTE_CHARS
        );
        assert!(text.starts_with(draft.as_str()));
        assert!(draft.as_str().contains('\n'));
        assert!(draft.as_str().contains('\t'));
        assert_eq!(draft.cursor(), draft.as_str().len());
    }

    #[test]
    fn paste_into_a_full_draft_retains_nothing_and_reports_truncation() {
        let full = "a".repeat(ComposerDraft::MAX_PASTE_CHARS);
        let mut draft = ComposerDraft::from(full.clone());
        assert_eq!(
            draft.insert_paste("extra"),
            PasteOutcome {
                retained_chars: 0,
                truncated: true,
            }
        );
        assert_eq!(draft.as_str(), full);
        assert_eq!(draft.cursor(), full.len());
    }

    #[test]
    fn edit_history_paste_is_undoable_and_reports_the_paste_outcome() {
        let mut edits = ComposerEditHistory::default();
        let mut draft = ComposerDraft::from("kept ");
        let text = format!("{}tail", "z".repeat(ComposerDraft::MAX_PASTE_CHARS));
        let outcome = edits.insert_paste(&mut draft, &text);
        assert!(outcome.truncated);
        assert_eq!(outcome.retained_chars, ComposerDraft::MAX_PASTE_CHARS - 5);
        assert_eq!(
            draft.as_str().chars().count(),
            ComposerDraft::MAX_PASTE_CHARS
        );
        assert!(edits.undo(&mut draft));
        assert_eq!(draft.as_str(), "kept ");
        assert_eq!(draft.cursor(), "kept ".len());
    }
}

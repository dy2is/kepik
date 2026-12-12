use crossterm::style::Color;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub symbol: char,
    pub fg: Color,
    pub bg: Color,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            symbol: ' ',
            fg: Color::Reset,
            bg: Color::Reset,
        }
    }
}

pub struct CellBuffer {
    pub width: u16,
    pub height: u16,
    pub cells: Vec<Cell>,
}

impl CellBuffer {
    pub fn new(width: u16, height: u16) -> Self {
        let size = (width as usize) * (height as usize);
        Self {
            width,
            height,
            cells: vec![Cell::default(); size],
        }
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        self.cells = vec![Cell::default(); (width as usize) * (height as usize)];
    }

    pub fn reset(&mut self) {
        for cell in &mut self.cells {
            *cell = Cell::default();
        }
    }

    fn row_range(&self, y: u16) -> Option<Range<usize>> {
        if y >= self.height {
            return None;
        }
        let width = usize::from(self.width);
        let start = usize::from(y) * width;
        Some(start..start + width)
    }

    fn row_mut(&mut self, y: u16) -> &mut [Cell] {
        self.row_range(y)
            .and_then(|range| self.cells.get_mut(range))
            .unwrap_or_default()
    }

    pub fn get(&self, x: u16, y: u16) -> Option<&Cell> {
        self.row(y).get(usize::from(x))
    }

    /// Raw cell access. Prefer the drawing methods to keep wide glyphs intact.
    pub fn get_mut(&mut self, x: u16, y: u16) -> Option<&mut Cell> {
        self.row_mut(y).get_mut(usize::from(x))
    }

    /// Return the row, or an empty slice if it is out of bounds.
    pub fn row(&self, y: u16) -> &[Cell] {
        self.row_range(y)
            .and_then(|range| self.cells.get(range))
            .unwrap_or_default()
    }

    /// Write a prefix that fits without splitting a grapheme across the edge.
    /// Combining marks that leave a single glyph's width unchanged are dropped;
    /// clusters that cannot fit the one-char representation use a replacement
    /// glyph and reserve the original cluster's columns.
    pub fn set_string(&mut self, x: u16, y: u16, s: &str, fg: Color, bg: Color) {
        let row = self.row_mut(y);
        let start = usize::from(x);
        let mut cursor = start;
        let blank = Cell {
            symbol: ' ',
            fg,
            bg,
        };

        for cluster in s.graphemes(true) {
            if cursor >= row.len() {
                break;
            }
            let Some(first) = cluster.chars().next() else {
                continue;
            };
            let (symbol, width, glyph_cells) = if first.is_control() {
                // A CRLF pair is one grapheme, but each control receives its
                // own replacement cell, as when written separately.
                let width = cluster.chars().count().min(row.len() - cursor);
                ('�', width, width)
            } else {
                let width = cluster.width();
                if width == 0 {
                    continue;
                }
                if width > row.len() - cursor {
                    break;
                }
                let mut printable = cluster.chars().filter(|c| c.width().unwrap_or(0) > 0);
                let symbol = match (printable.next(), printable.next()) {
                    (Some(c), None) if c.width() == Some(width) => c,
                    _ => '�',
                };
                (symbol, width, 1)
            };

            if cursor == start {
                clear_overlapping_lead(row, start);
            }
            row[cursor..cursor + glyph_cells].fill(Cell { symbol, ..blank });
            row[cursor + glyph_cells..cursor + width].fill(blank);
            cursor += width;
        }
    }

    pub fn fill_line(&mut self, y: u16, fg: Color, bg: Color) {
        self.row_mut(y).fill(Cell {
            symbol: ' ',
            fg,
            bg,
        });
    }

    pub fn fill_rect(&mut self, start_x: u16, start_y: u16, w: u16, h: u16, fg: Color, bg: Color) {
        let end_x = start_x.saturating_add(w).min(self.width);
        let end_y = start_y.saturating_add(h).min(self.height);
        if start_x >= end_x || start_y >= end_y {
            return;
        }
        let columns = usize::from(start_x)..usize::from(end_x);
        for y in start_y..end_y {
            let row = self.row_mut(y);
            if columns.end <= row.len() {
                clear_overlapping_lead(row, columns.start);
                row[columns.clone()].fill(Cell {
                    symbol: ' ',
                    fg,
                    bg,
                });
            }
        }
    }
}

/// The tail of an existing wide glyph consists of styled spaces. If a write
/// starts in that tail, blank the lead too, keeping its style outside the write.
fn clear_overlapping_lead(row: &mut [Cell], start: usize) {
    if let Some(lead) = row[..start].iter().rposition(|cell| cell.symbol != ' ') {
        if row[lead].symbol.width().unwrap_or(0) > start - lead {
            row[lead].symbol = ' ';
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CellBuffer;
    use crossterm::style::Color;

    #[test]
    fn zero_sized_buffers_ignore_writes_and_resize_cleanly() {
        for (width, height) in [(0, 0), (0, 1), (1, 0)] {
            let mut buffer = CellBuffer::new(width, height);
            buffer.set_string(0, 0, "界", Color::White, Color::Black);
            buffer.fill_line(0, Color::White, Color::Black);
            buffer.fill_rect(0, 0, 2, 2, Color::White, Color::Black);
            assert!(buffer.cells.is_empty());
            assert!(buffer.get(0, 0).is_none());
            assert!(buffer.row(u16::MAX).is_empty());
            buffer.resize(2, 1);
            assert_eq!(buffer.cells.len(), 2);
            assert_eq!(buffer.get(1, 0).unwrap().symbol, ' ');
        }
    }

    #[test]
    fn rectangles_near_u16_max_clip_without_overflow_or_wraparound() {
        let mut buffer = CellBuffer::new(3, 2);
        buffer.set_string(0, 0, "abc", Color::White, Color::Black);
        buffer.set_string(0, 1, "def", Color::White, Color::Black);
        buffer.fill_rect(u16::MAX, u16::MAX, 10, 10, Color::Red, Color::Blue);
        assert_eq!(
            buffer.row(0).iter().map(|c| c.symbol).collect::<String>(),
            "abc"
        );
        assert_eq!(
            buffer.row(1).iter().map(|c| c.symbol).collect::<String>(),
            "def"
        );
        buffer.fill_rect(2, 1, u16::MAX, u16::MAX, Color::Red, Color::Blue);
        assert_eq!(
            buffer.row(1).iter().map(|c| c.symbol).collect::<String>(),
            "de "
        );
        assert_eq!(buffer.get(2, 1).unwrap().bg, Color::Blue);
        assert!(buffer.get(u16::MAX, u16::MAX).is_none());
    }

    #[test]
    fn out_of_bounds_strings_do_not_change_another_row() {
        let mut buffer = CellBuffer::new(2, 2);
        buffer.set_string(0, 1, "xy", Color::White, Color::Black);
        buffer.set_string(2, 0, "oops", Color::Red, Color::Blue);
        buffer.set_string(u16::MAX, 0, "oops", Color::Red, Color::Blue);
        buffer.set_string(0, 2, "oops", Color::Red, Color::Blue);
        assert_eq!(
            buffer.row(0).iter().map(|c| c.symbol).collect::<String>(),
            "  "
        );
        assert_eq!(
            buffer.row(1).iter().map(|c| c.symbol).collect::<String>(),
            "xy"
        );
    }

    #[test]
    fn overwriting_a_wide_character_continuation_clears_its_lead() {
        let mut buffer = CellBuffer::new(3, 1);
        buffer.set_string(0, 0, "界x", Color::White, Color::Black);
        buffer.set_string(1, 0, "a", Color::Red, Color::Blue);
        assert_eq!(
            buffer.row(0).iter().map(|c| c.symbol).collect::<String>(),
            " ax"
        );
    }

    #[test]
    fn writing_a_wide_character_clears_an_overlapped_wide_lead() {
        let mut buffer = CellBuffer::new(4, 1);
        buffer.set_string(1, 0, "界", Color::White, Color::Black);
        buffer.set_string(0, 0, "界", Color::Red, Color::Blue);
        assert_eq!(
            buffer.row(0).iter().map(|c| c.symbol).collect::<String>(),
            "界   "
        );
    }

    #[test]
    fn filling_a_wide_character_continuation_clears_its_lead() {
        let mut buffer = CellBuffer::new(4, 1);
        buffer.set_string(0, 0, "a\u{17d8}", Color::White, Color::Black);
        buffer.fill_rect(3, 0, 1, 1, Color::Red, Color::Blue);
        assert_eq!(
            buffer.row(0).iter().map(|c| c.symbol).collect::<String>(),
            "a   "
        );
        assert_eq!(buffer.get(1, 0).unwrap().bg, Color::Black);
        assert_eq!(buffer.get(3, 0).unwrap().bg, Color::Blue);
    }

    #[test]
    fn a_joined_emoji_is_clipped_as_one_grapheme() {
        let mut buffer = CellBuffer::new(3, 2);
        buffer.set_string(2, 0, "👩‍💻", Color::White, Color::Black);
        assert!(buffer
            .row(0)
            .iter()
            .all(|cell| *cell == super::Cell::default()));
        buffer.set_string(0, 1, "👩‍💻a", Color::White, Color::Black);
        assert_eq!(
            buffer.row(1).iter().map(|c| c.symbol).collect::<String>(),
            "� a"
        );
    }

    #[test]
    fn wide_glyph_at_last_cell_leaves_row_and_next_row_untouched() {
        let mut buffer = CellBuffer::new(2, 2);
        buffer.set_string(0, 1, "ok", Color::White, Color::Black);
        buffer.set_string(1, 0, "界a", Color::Red, Color::Blue);
        assert_eq!(
            buffer.row(0).iter().map(|c| c.symbol).collect::<String>(),
            "  "
        );
        assert_eq!(
            buffer.row(1).iter().map(|c| c.symbol).collect::<String>(),
            "ok"
        );
    }

    #[test]
    fn ascii_text_keeps_one_cell_per_character() {
        let mut buffer = CellBuffer::new(5, 1);
        buffer.set_string(0, 0, "hello", Color::White, Color::Black);
        assert_eq!(
            buffer
                .row(0)
                .iter()
                .map(|cell| cell.symbol)
                .collect::<String>(),
            "hello"
        );
    }

    #[test]
    fn wide_character_marks_its_second_cell_as_continuation_space() {
        let mut buffer = CellBuffer::new(4, 1);
        buffer.set_string(1, 0, "界a", Color::White, Color::Black);

        assert_eq!(buffer.get(1, 0).unwrap().symbol, '界');
        assert_eq!(buffer.get(2, 0).unwrap().symbol, ' ');
        assert_eq!(buffer.get(2, 0).unwrap().fg, Color::White);
        assert_eq!(buffer.get(2, 0).unwrap().bg, Color::Black);
        assert_eq!(buffer.get(3, 0).unwrap().symbol, 'a');
    }

    #[test]
    fn zero_width_combining_mark_does_not_advance_the_cell_cursor() {
        let mut buffer = CellBuffer::new(3, 1);
        buffer.set_string(0, 0, "e\u{301}x", Color::White, Color::Black);

        assert_eq!(buffer.get(0, 0).unwrap().symbol, 'e');
        assert_eq!(buffer.get(1, 0).unwrap().symbol, 'x');
        assert_eq!(buffer.get(2, 0).unwrap().symbol, ' ');
    }

    #[test]
    fn wide_character_that_would_cross_right_edge_is_not_partially_written() {
        let mut buffer = CellBuffer::new(3, 1);
        buffer.set_string(1, 0, "a界b", Color::White, Color::Black);

        assert_eq!(buffer.get(1, 0).unwrap().symbol, 'a');
        assert_eq!(buffer.get(2, 0).unwrap().symbol, ' ');
    }

    #[test]
    fn control_characters_are_replaced_with_visible_replacement_cells() {
        let mut buffer = CellBuffer::new(4, 1);
        buffer.set_string(0, 0, "a\nb\u{1b}", Color::White, Color::Black);

        assert_eq!(buffer.get(0, 0).unwrap().symbol, 'a');
        assert_eq!(buffer.get(1, 0).unwrap().symbol, '�');
        assert_eq!(buffer.get(2, 0).unwrap().symbol, 'b');
        assert_eq!(buffer.get(3, 0).unwrap().symbol, '�');
    }
}

//! Unified-diff parsing and presentation (M3E trust surface, §7.4).
//!
//! The daemon sends a diff as opaque text. This module parses it into files,
//! hunks, and signed lines so every surface (the transcript tool card and the
//! approval-gate preview) shares one representation:
//!
//! - every content line keeps its `+`, `-`, or space sign, so monochrome and
//!   ASCII terminals read the same change as a color terminal;
//! - old/new line numbers are shown when the hunk header provides them and
//!   the width allows it;
//! - a hunk whose declared length is not satisfied is flagged as incomplete,
//!   and the renderer says so instead of implying the preview is whole.
//!
//! Nothing here issues RPCs or reads files.

use crate::capability::GlyphTier;
use crate::state::StyledSpan;
use crate::surface::{structural_glyph, CellStyle, Rect, Surface};
use crate::theme::Theme;
use crossterm::style::Color;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffLineKind {
    Context,
    Add,
    Remove,
    /// `\ No newline at end of file` — metadata about the previous line.
    NoNewline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffLine {
    pub(crate) kind: DiffLineKind,
    pub(crate) old_no: Option<usize>,
    pub(crate) new_no: Option<usize>,
    /// Content without the leading sign.
    pub(crate) text: String,
    /// 1-based source line this content line came from, so overlay surfaces
    /// can report the true shown span even when wrapped or capped.
    pub(crate) source: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DiffHunk {
    pub(crate) old_start: Option<usize>,
    pub(crate) old_len: usize,
    pub(crate) new_start: Option<usize>,
    pub(crate) new_len: usize,
    /// Text after the closing `@@` (usually the enclosing function).
    pub(crate) section: String,
    pub(crate) lines: Vec<DiffLine>,
    /// True when the header declared more lines than the retained text has.
    pub(crate) incomplete: bool,
    /// 1-based source line of the `@@` header; `0` for the implicit hunk the
    /// parser synthesizes around bare signed lines (nothing to report there).
    pub(crate) source: usize,
}

impl DiffHunk {
    fn has_numbers(&self) -> bool {
        self.old_start.is_some() && self.new_start.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileChange {
    Modified,
    Added,
    Deleted,
    Renamed,
    Binary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffFile {
    pub(crate) old_path: Option<String>,
    pub(crate) new_path: Option<String>,
    pub(crate) change: FileChange,
    pub(crate) hunks: Vec<DiffHunk>,
    pub(crate) additions: usize,
    pub(crate) deletions: usize,
    /// 1-based source span of the header material that opened this file (a
    /// `---`/`+++` pair spans two lines; a `diff --git` line spans one).
    /// `None` when no header material exists (implicit-hunk files).
    pub(crate) source_span: Option<(usize, usize)>,
}

impl DiffFile {
    fn new() -> Self {
        Self {
            old_path: None,
            new_path: None,
            change: FileChange::Modified,
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
            source_span: None,
        }
    }

    /// The display path: the new path for adds/edits, the old for deletes,
    /// and `old -> new` for renames.
    pub(crate) fn display_path(&self, glyph: GlyphTier) -> String {
        match (&self.old_path, &self.new_path) {
            (Some(old), Some(new)) if old != new => {
                let arrow = match glyph {
                    GlyphTier::Ascii => "->",
                    GlyphTier::UnicodeSafe => "→",
                };
                format!("{old} {arrow} {new}")
            }
            (_, Some(new)) => new.clone(),
            (Some(old), None) => old.clone(),
            (None, None) => "changes".to_owned(),
        }
    }

    /// The affected new-file line range, when hunk headers provide it.
    pub(crate) fn line_range(&self) -> Option<(usize, usize)> {
        let first = self.hunks.iter().find(|hunk| hunk.has_numbers())?;
        let last = self.hunks.iter().rev().find(|hunk| hunk.has_numbers())?;
        let start = first.new_start?;
        let end = last
            .new_start?
            .checked_add(last.new_len.saturating_sub(1))?;
        Some((start, end.max(start)))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParsedDiff {
    pub(crate) files: Vec<DiffFile>,
    /// True number of source lines in the payload, even beyond the parse
    /// cap, so the renderer can state how much was held back.
    pub(crate) total_lines: usize,
    /// Source lines actually parsed (never more than `total_lines`).
    pub(crate) parsed_lines: usize,
}

/// Hard cap on parsed source lines. The daemon sends bounded previews, but
/// the client must not trust that: beyond the cap the diff is reported as
/// truncated with true totals instead of materializing an unbounded row set.
pub(crate) const MAX_DIFF_LINES: usize = 4000;

impl ParsedDiff {
    #[allow(dead_code)] // Totals for the gate preview headline (lane TA).
    pub(crate) fn additions(&self) -> usize {
        self.files.iter().map(|file| file.additions).sum()
    }

    #[allow(dead_code)] // Totals for the gate preview headline (lane TA).
    pub(crate) fn deletions(&self) -> usize {
        self.files.iter().map(|file| file.deletions).sum()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// True when any hunk declared more lines than the retained preview.
    pub(crate) fn incomplete(&self) -> bool {
        self.files
            .iter()
            .flat_map(|file| &file.hunks)
            .any(|hunk| hunk.incomplete)
    }

    /// True when source lines beyond [`MAX_DIFF_LINES`] were not parsed.
    pub(crate) fn truncated(&self) -> bool {
        self.parsed_lines < self.total_lines
    }
}

/// True when the payload carries a hunk header or a `---`/`+++` file pair —
/// i.e. the shared parser will read it as a diff rather than as a command or
/// prose preview. One predicate for every surface, so the approval-gate
/// preview and the transcript card can never disagree about what is a diff.
pub(crate) fn looks_like_unified_diff(text: &str) -> bool {
    let mut minus = false;
    for line in text.lines() {
        if line.starts_with("@@ ") {
            return true;
        }
        if line.starts_with("--- ") {
            minus = true;
        } else if minus && line.starts_with("+++ ") {
            return true;
        }
    }
    false
}

/// Strip the conventional `a/`/`b/` prefixes; `/dev/null` means absent.
fn header_path(raw: &str) -> Option<String> {
    // Git appends a tab and timestamp for some formats.
    let raw = raw.split('\t').next().unwrap_or(raw).trim();
    if raw.is_empty() || raw == "/dev/null" {
        return None;
    }
    let stripped = raw
        .strip_prefix("a/")
        .or_else(|| raw.strip_prefix("b/"))
        .unwrap_or(raw);
    Some(stripped.to_owned())
}

/// Parse `-a,b +c,d` from a hunk header. Missing lengths default to 1.
fn parse_hunk_header(line: &str) -> Option<DiffHunk> {
    let rest = line.strip_prefix("@@ ")?;
    let close = rest.find(" @@")?;
    let ranges = &rest[..close];
    let section = rest[close + 3..].trim().to_owned();
    let mut parts = ranges.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let range = |text: &str| -> Option<(usize, usize)> {
        let mut pieces = text.splitn(2, ',');
        let start = pieces.next()?.parse().ok()?;
        let len = match pieces.next() {
            Some(len) => len.parse().ok()?,
            None => 1,
        };
        Some((start, len))
    };
    let (old_start, old_len) = range(old)?;
    let (new_start, new_len) = range(new)?;
    Some(DiffHunk {
        old_start: Some(old_start),
        old_len,
        new_start: Some(new_start),
        new_len,
        section,
        lines: Vec::new(),
        incomplete: false,
        source: 0,
    })
}

struct HunkCursor {
    old_next: Option<usize>,
    new_next: Option<usize>,
    old_seen: usize,
    new_seen: usize,
}

/// Parse a unified diff. Unknown lines outside hunks are treated as file
/// metadata; bare `+`/`-` lines without headers form one implicit hunk.
/// Parsing stops at [`MAX_DIFF_LINES`] source lines; the true total is kept
/// on the result so the renderer can report the held-back remainder.
pub(crate) fn parse_unified_diff(text: &str) -> ParsedDiff {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut cursor: Option<HunkCursor> = None;
    let lines: Vec<&str> = text.split('\n').collect();
    // A trailing newline produces one empty final element that is not a line.
    let total = if text.ends_with('\n') {
        lines.len().saturating_sub(1)
    } else {
        lines.len()
    };
    let count = total.min(MAX_DIFF_LINES);

    fn close_hunk(files: &mut [DiffFile], cursor: &mut Option<HunkCursor>) {
        if let (Some(file), Some(state)) = (files.last_mut(), cursor.take()) {
            if let Some(hunk) = file.hunks.last_mut() {
                if hunk.has_numbers()
                    && (state.old_seen < hunk.old_len || state.new_seen < hunk.new_len)
                {
                    hunk.incomplete = true;
                }
            }
        }
    }

    fn counted_hunk_has_room(files: &[DiffFile], cursor: &Option<HunkCursor>) -> bool {
        let (Some(file), Some(state)) = (files.last(), cursor.as_ref()) else {
            return false;
        };
        file.hunks.last().is_some_and(|hunk| {
            hunk.has_numbers() && (state.old_seen < hunk.old_len || state.new_seen < hunk.new_len)
        })
    }

    let mut index = 0;
    while index < count {
        let line = lines[index].strip_suffix('\r').unwrap_or(lines[index]);
        index += 1;
        // 1-based source number of `line` (index already advanced past it).
        let source = index;

        if let Some(rest) = line.strip_prefix("diff --git ") {
            close_hunk(&mut files, &mut cursor);
            let mut file = DiffFile::new();
            if let Some(split) = rest.find(" b/") {
                file.old_path = header_path(&rest[..split]);
                file.new_path = header_path(&rest[split + 1..]);
            }
            file.source_span = Some((source, source));
            files.push(file);
            continue;
        }

        let in_counted_hunk = counted_hunk_has_room(&files, &cursor);
        if !in_counted_hunk
            && line.starts_with("--- ")
            && lines
                .get(index)
                .is_some_and(|next| index < count && next.starts_with("+++ "))
        {
            close_hunk(&mut files, &mut cursor);
            let reuse = files
                .last()
                .is_some_and(|file| file.hunks.is_empty() && file.change != FileChange::Binary);
            if !reuse {
                files.push(DiffFile::new());
            }
            let old = header_path(&line[4..]);
            let new_line = lines[index].strip_suffix('\r').unwrap_or(lines[index]);
            let new = header_path(&new_line[4..]);
            index += 1;
            let file = files.last_mut().expect("file pushed above");
            match (&old, &new) {
                (None, Some(_)) => file.change = FileChange::Added,
                (Some(_), None) => file.change = FileChange::Deleted,
                (Some(old), Some(new)) if old != new => file.change = FileChange::Renamed,
                _ => {}
            }
            file.old_path = old.or(file.old_path.take());
            file.new_path = new.or(file.new_path.take());
            if file.change == FileChange::Deleted {
                file.new_path = None;
            }
            if file.change == FileChange::Added {
                file.old_path = None;
            }
            // The `---` line is `source`; the `+++` line follows it, so the
            // pair is the two source lines one FILE headline represents.
            file.source_span = Some((source, source + 1));
            continue;
        }

        // A lone `---`/`+++` header (no partner line) is still a header,
        // never a removed/added line.
        if !in_counted_hunk && (line.starts_with("--- ") || line.starts_with("+++ ")) {
            close_hunk(&mut files, &mut cursor);
            let path = header_path(&line[4..]);
            let start_new = files.last().is_none_or(|file| !file.hunks.is_empty());
            if start_new {
                files.push(DiffFile::new());
            }
            let file = files.last_mut().expect("file exists");
            if line.starts_with("+++ ") {
                file.new_path = path.or(file.new_path.take());
            } else {
                file.old_path = path.or(file.old_path.take());
            }
            if file.source_span.is_none() {
                file.source_span = Some((source, source));
            }
            continue;
        }

        if line.starts_with("@@ ") {
            if let Some(mut hunk) = parse_hunk_header(line) {
                close_hunk(&mut files, &mut cursor);
                if files.is_empty() {
                    files.push(DiffFile::new());
                }
                hunk.source = source;
                cursor = Some(HunkCursor {
                    old_next: hunk.old_start,
                    new_next: hunk.new_start,
                    old_seen: 0,
                    new_seen: 0,
                });
                files.last_mut().expect("file exists").hunks.push(hunk);
                continue;
            }
        }

        let kind = match line.chars().next() {
            Some('+') => Some(DiffLineKind::Add),
            Some('-') => Some(DiffLineKind::Remove),
            Some(' ') => Some(DiffLineKind::Context),
            Some('\\') => Some(DiffLineKind::NoNewline),
            None if cursor.is_some() => Some(DiffLineKind::Context),
            _ => None,
        };
        let Some(kind) = kind else {
            // File metadata outside a hunk. Only the facts the header needs
            // are kept; index/mode lines are not painted.
            if cursor.is_some() {
                close_hunk(&mut files, &mut cursor);
            }
            if files.is_empty() {
                files.push(DiffFile::new());
            }
            let file = files.last_mut().expect("file exists");
            if line.starts_with("new file") {
                file.change = FileChange::Added;
            } else if line.starts_with("deleted file") {
                file.change = FileChange::Deleted;
            } else if let Some(path) = line.strip_prefix("rename from ") {
                file.change = FileChange::Renamed;
                file.old_path = Some(path.trim().to_owned());
            } else if let Some(path) = line.strip_prefix("rename to ") {
                file.change = FileChange::Renamed;
                file.new_path = Some(path.trim().to_owned());
            } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                file.change = FileChange::Binary;
            }
            continue;
        };

        if cursor.is_none() {
            // Bare signed lines without a header: one implicit hunk.
            if files.is_empty() || files.last().is_some_and(|f| f.change == FileChange::Binary) {
                files.push(DiffFile::new());
            }
            files
                .last_mut()
                .expect("file exists")
                .hunks
                .push(DiffHunk::default());
            cursor = Some(HunkCursor {
                old_next: None,
                new_next: None,
                old_seen: 0,
                new_seen: 0,
            });
        }
        let file = files.last_mut().expect("file exists");
        let state = cursor.as_mut().expect("cursor exists");
        let numbered = file.hunks.last().is_some_and(DiffHunk::has_numbers);
        let text = if line.is_empty() { "" } else { &line[1..] };
        let (old_no, new_no) = match kind {
            DiffLineKind::Context => {
                let numbers = (state.old_next, state.new_next);
                state.old_next = state.old_next.and_then(|n| n.checked_add(1));
                state.new_next = state.new_next.and_then(|n| n.checked_add(1));
                state.old_seen += 1;
                state.new_seen += 1;
                numbers
            }
            DiffLineKind::Remove => {
                file.deletions += 1;
                let number = state.old_next;
                state.old_next = state.old_next.and_then(|n| n.checked_add(1));
                state.old_seen += 1;
                (number, None)
            }
            DiffLineKind::Add => {
                file.additions += 1;
                let number = state.new_next;
                state.new_next = state.new_next.and_then(|n| n.checked_add(1));
                state.new_seen += 1;
                (None, number)
            }
            DiffLineKind::NoNewline => (None, None),
        };
        let (old_no, new_no) = if numbered {
            (old_no, new_no)
        } else {
            (None, None)
        };
        file.hunks
            .last_mut()
            .expect("hunk exists")
            .lines
            .push(DiffLine {
                kind,
                old_no,
                new_no,
                text: text.to_owned(),
                source,
            });
    }
    // Keep counting changes in the last retained file without retaining tail
    // rows. Track remaining hunk counts so header-like content is not treated
    // as the next file, even in a hunk that starts beyond the cap.
    if count < total {
        let mut remaining = cursor.as_ref().and_then(|state| {
            let hunk = files.last()?.hunks.last()?;
            hunk.has_numbers().then(|| {
                (
                    hunk.old_len.saturating_sub(state.old_seen),
                    hunk.new_len.saturating_sub(state.new_seen),
                )
            })
        });
        if let Some(file) = files
            .last_mut()
            .filter(|file| file.change != FileChange::Binary)
        {
            for raw in &lines[count..total] {
                let line = raw.strip_suffix('\r').unwrap_or(raw);
                let in_hunk = remaining.is_some_and(|(old, new)| old > 0 || new > 0);
                if line.starts_with("diff --git ")
                    || (!in_hunk && (line.starts_with("--- ") || line.starts_with("+++ ")))
                {
                    break;
                }
                if let Some(hunk) = parse_hunk_header(line) {
                    remaining = Some((hunk.old_len, hunk.new_len));
                    continue;
                }
                let (old, new) = match line.as_bytes().first() {
                    Some(b'+') => {
                        file.additions += 1;
                        (0, 1)
                    }
                    Some(b'-') => {
                        file.deletions += 1;
                        (1, 0)
                    }
                    Some(b' ') | None => (1, 1),
                    Some(b'\\') => continue,
                    _ => {
                        remaining = None;
                        continue;
                    }
                };
                if let Some((old_left, new_left)) = &mut remaining {
                    *old_left = old_left.saturating_sub(old);
                    *new_left = new_left.saturating_sub(new);
                }
            }
        }
    }
    close_hunk(&mut files, &mut cursor);
    // A header-only section that is neither binary nor a pure add/delete
    // carries no change to show.
    files.retain(|file| {
        !file.hunks.is_empty()
            || file.change != FileChange::Modified
            || file.old_path.is_some()
            || file.new_path.is_some()
    });
    ParsedDiff {
        files,
        total_lines: total,
        parsed_lines: count,
    }
}

// ── Presentation ────────────────────────────────────────────────────────────

/// One painted diff row: styled spans plus the row's tonal background.
#[derive(Clone, Debug)]
pub(crate) struct DiffRow {
    pub(crate) spans: Vec<StyledSpan>,
    pub(crate) bg: Option<Color>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DiffOptions {
    /// Cells available for one row.
    pub(crate) width: usize,
    pub(crate) glyph: GlyphTier,
    /// The surface the diff sits on (the island fill).
    pub(crate) surface: Color,
    /// Show the per-file header row.
    pub(crate) file_headers: bool,
    /// Show hunk bodies. `false` keeps only file headers (collapsed card).
    pub(crate) bodies: bool,
    /// Row budget for bodies; hidden rows are counted, never silently lost.
    pub(crate) max_rows: Option<usize>,
}

/// Mix two RGB colors; non-RGB inputs fall back to `base` so ANSI/monochrome
/// terminals keep the plain surface instead of an arbitrary tint.
pub(crate) fn tone_mix(tint: Color, base: Color, tint_percent: u16) -> Color {
    match (tint, base) {
        (
            Color::Rgb { r, g, b },
            Color::Rgb {
                r: br,
                g: bg,
                b: bb,
            },
        ) => {
            let mix = |a: u8, b: u8| -> u8 {
                ((u16::from(a) * tint_percent + u16::from(b) * (100 - tint_percent)) / 100) as u8
            };
            Color::Rgb {
                r: mix(r, br),
                g: mix(g, bg),
                b: mix(b, bb),
            }
        }
        _ => base,
    }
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

/// Wrap plain text to `width` cells on grapheme boundaries. Controls and
/// tabs are made safe first; a cluster wider than the row becomes U+FFFD.
pub(crate) fn wrap_cells(text: &str, width: usize) -> Vec<String> {
    let text = crate::markdown::sanitize_text(text);
    if width == 0 {
        return vec![String::new()];
    }
    let mut rows = vec![String::new()];
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        if grapheme == "\n" {
            rows.push(String::new());
            used = 0;
            continue;
        }
        let mut cells = grapheme.width();
        let grapheme = if cells == 0 || cells > width {
            cells = 1;
            "\u{fffd}"
        } else {
            grapheme
        };
        if used + cells > width {
            rows.push(String::new());
            used = 0;
        }
        rows.last_mut().expect("row exists").push_str(grapheme);
        used += cells;
    }
    rows
}

/// Truncate to `width` cells with a trailing ellipsis (ASCII-safe).
pub(crate) fn clip_cells(text: &str, width: usize, glyph: GlyphTier) -> String {
    let text = crate::markdown::sanitize_text(text).replace('\n', " ");
    if text.width() <= width {
        return text;
    }
    let ellipsis = match glyph {
        GlyphTier::Ascii => "...",
        GlyphTier::UnicodeSafe => "…",
    };
    let budget = width.saturating_sub(ellipsis.width());
    let mut out = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let cells = grapheme.width();
        if used + cells > budget {
            break;
        }
        out.push_str(grapheme);
        used += cells;
    }
    if width >= ellipsis.width() {
        out.push_str(ellipsis);
    }
    out
}

/// Pad `left` and right-align `right` inside `width` cells. The left side is
/// clipped first so the right-hand fact is never lost.
pub(crate) fn split_row(
    left: Vec<StyledSpan>,
    right: Vec<StyledSpan>,
    width: usize,
    fill: (Color, Option<Color>),
    glyph: GlyphTier,
) -> Vec<StyledSpan> {
    let right_width: usize = right.iter().map(|s| s.text.width()).sum();
    let left_budget = width.saturating_sub(right_width + usize::from(right_width > 0));
    let mut out = Vec::new();
    let mut used = 0;
    for mut piece in left {
        let piece_width = piece.text.width();
        if used + piece_width > left_budget {
            piece.text = clip_cells(&piece.text, left_budget.saturating_sub(used), glyph);
            used += piece.text.width();
            out.push(piece);
            break;
        }
        used += piece_width;
        out.push(piece);
    }
    if right_width > 0 && right_width <= width {
        let gap = width.saturating_sub(used + right_width);
        if gap > 0 {
            out.push(span(" ".repeat(gap), fill.0, fill.1, false));
        }
        out.extend(right);
    } else if used < width {
        out.push(span(" ".repeat(width - used), fill.0, fill.1, false));
    }
    out
}

/// Header row for one file: path on the left, `+A -D` and range on the right.
pub(crate) fn file_header_spans(
    file: &DiffFile,
    width: usize,
    theme: &Theme,
    glyph: GlyphTier,
    bg: Color,
) -> Vec<StyledSpan> {
    let bg = Some(bg);
    let change = match file.change {
        FileChange::Added => Some("new file"),
        FileChange::Deleted => Some("deleted"),
        FileChange::Renamed => Some("renamed"),
        FileChange::Binary => Some("binary"),
        FileChange::Modified => None,
    };
    let mut left = vec![span(file.display_path(glyph), theme.on_surface, bg, true)];
    if let Some(change) = change {
        left.push(span(
            format!("  {change}"),
            theme.on_surface_variant,
            bg,
            false,
        ));
    }
    let mut right = vec![
        span(format!("+{}", file.additions), theme.success, bg, true),
        span(" ", theme.on_surface_variant, bg, false),
        span(format!("-{}", file.deletions), theme.error, bg, true),
    ];
    if let Some((start, end)) = file.line_range() {
        let range = if start == end {
            format!("  L{start}")
        } else {
            format!("  L{start}-{end}")
        };
        // The range is the first fact to drop on a narrow row.
        if width >= 48 {
            right.push(span(range, theme.on_surface_variant, bg, false));
        }
    }
    // Spec §6.4: stats ride adjacent to the path, never right-aligned to
    // the edge. On narrow rows the path yields before the totals.
    let stats_width: usize = right.iter().map(|piece| piece.text.width()).sum();
    let separator = 2usize;
    if width <= stats_width + separator {
        let mut out = Vec::new();
        let mut used = 0usize;
        for piece in right {
            if used >= width {
                break;
            }
            let text = clip_cells(&piece.text, width - used, glyph);
            used += text.width();
            out.push(StyledSpan { text, ..piece });
        }
        return out;
    }
    let path_budget = width - stats_width - separator;
    let mut spans = Vec::new();
    let mut used = 0usize;
    for piece in left {
        if used >= path_budget {
            break;
        }
        let text = clip_cells(&piece.text, path_budget - used, glyph);
        used += text.width();
        spans.push(StyledSpan { text, ..piece });
    }
    spans.push(span("  ", theme.on_surface_variant, bg, false));
    spans.extend(right);
    spans
}

/// Maximum digits the optional number gutter may reserve. A payload with an
/// absurd line number (for example `usize::MAX`) must not widen the gutter
/// for every other row and push the real numbers out of view; the row that
/// does not fit keeps its sign and content, and simply shows no number.
const MAX_GUTTER_DIGITS: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gutter {
    Both(usize),
    Single(usize),
    None,
}

impl Gutter {
    fn width(self) -> usize {
        match self {
            Self::Both(digits) => digits * 2 + 2,
            Self::Single(digits) => digits + 1,
            Self::None => 0,
        }
    }
}

/// Render a parsed diff to rows. Sign glyphs carry the meaning; tone only
/// reinforces it, so monochrome output keeps every `+`/`-`.
pub(crate) fn diff_rows(diff: &ParsedDiff, options: DiffOptions, theme: &Theme) -> Vec<DiffRow> {
    let width = options.width;
    let mut rows = Vec::new();
    if width == 0 {
        return rows;
    }
    let base = options.surface;
    let header_bg = theme.surface_container_high;
    let max_line = diff
        .files
        .iter()
        .flat_map(|file| &file.hunks)
        .flat_map(|hunk| &hunk.lines)
        .flat_map(|line| [line.old_no, line.new_no])
        .flatten()
        .max();
    let gutter = match max_line {
        Some(max) => {
            let digits = max.to_string().len().clamp(2, MAX_GUTTER_DIGITS);
            if width >= 48 {
                Gutter::Both(digits)
            } else if width >= 28 {
                Gutter::Single(digits)
            } else {
                Gutter::None
            }
        }
        None => Gutter::None,
    };
    let mut body_rows = 0usize;
    let mut hidden = 0usize;
    let budget = options.max_rows.unwrap_or(usize::MAX);

    for file in &diff.files {
        if options.file_headers {
            rows.push(DiffRow {
                spans: file_header_spans(file, width, theme, options.glyph, header_bg),
                bg: Some(header_bg),
            });
        }
        if !options.bodies {
            continue;
        }
        if file.change == FileChange::Binary && file.hunks.is_empty() {
            rows.push(DiffRow {
                spans: vec![span(
                    clip_cells("binary file changed; no text diff", width, options.glyph),
                    theme.on_surface_variant,
                    Some(base),
                    false,
                )],
                bg: Some(base),
            });
            continue;
        }
        for hunk in &file.hunks {
            if hunk.has_numbers() {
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
                if body_rows < budget {
                    // The hunk header rides the diff_hunk role on the card
                    // wash (spec §6.4), ending secondary-as-hunk.
                    rows.push(DiffRow {
                        spans: vec![span(
                            clip_cells(&text, width, options.glyph),
                            theme.diff_hunk,
                            Some(base),
                            false,
                        )],
                        bg: Some(base),
                    });
                    body_rows += 1;
                } else {
                    hidden += 1;
                }
            }
            for line in &hunk.lines {
                // Sign inks and washes are load-validated theme roles now
                // (spec §2 diff-*): the signs stay ASCII and carry the
                // meaning, the tone only reinforces it.
                let (sign, fg, bg) = match line.kind {
                    DiffLineKind::Add => ('+', theme.diff_added_ink, theme.diff_added_wash),
                    DiffLineKind::Remove => ('-', theme.diff_removed_ink, theme.diff_removed_wash),
                    DiffLineKind::Context => (' ', theme.on_surface_variant, base),
                    DiffLineKind::NoNewline => ('\\', theme.on_surface_variant, base),
                };
                // The sign is structural and must remain visible even when
                // the viewport is narrower than the optional number gutter.
                // A zero-cell content budget is valid: it emits an empty
                // content piece instead of forcing a row past the measure.
                let content_width = width.saturating_sub(gutter.width() + 1);
                let pieces = if line.kind == DiffLineKind::NoNewline {
                    vec![clip_cells(&line.text, content_width, options.glyph)]
                } else {
                    wrap_cells(&line.text, content_width)
                };
                for (piece_index, piece) in pieces.into_iter().enumerate() {
                    if body_rows >= budget {
                        hidden += 1;
                        continue;
                    }
                    let mut spans = Vec::new();
                    let number = |value: Option<usize>, digits: usize| match value {
                        Some(value) if piece_index == 0 && value.to_string().len() <= digits => {
                            format!("{value:>digits$}")
                        }
                        _ => " ".repeat(digits),
                    };
                    match gutter {
                        Gutter::Both(digits) => spans.push(span(
                            format!(
                                "{} {} ",
                                number(line.old_no, digits),
                                number(line.new_no, digits)
                            ),
                            theme.outline,
                            Some(bg),
                            false,
                        )),
                        Gutter::Single(digits) => spans.push(span(
                            format!("{} ", number(line.new_no.or(line.old_no), digits)),
                            theme.outline,
                            Some(bg),
                            false,
                        )),
                        Gutter::None => {}
                    }
                    let is_change = matches!(line.kind, DiffLineKind::Add | DiffLineKind::Remove);
                    spans.push(span(sign.to_string(), fg, Some(bg), is_change));
                    let used = gutter.width() + 1 + piece.width();
                    let text_fg = if is_change { theme.on_surface } else { fg };
                    spans.push(StyledSpan {
                        text: piece,
                        fg: text_fg,
                        bg: Some(bg),
                        bold: false,
                        italic: line.kind == DiffLineKind::NoNewline,
                        underline: false,
                        strike: false,
                    });
                    if used < width {
                        spans.push(span(" ".repeat(width - used), fg, Some(bg), false));
                    }
                    rows.push(DiffRow {
                        spans,
                        bg: Some(bg),
                    });
                    body_rows += 1;
                }
            }
        }
    }

    if options.bodies && hidden > 0 {
        let more = structural_glyph(options.glyph, '…', '.');
        let separator = structural_glyph(options.glyph, '·', '-');
        let text = format!("{more} {hidden} more diff rows {separator} Ctrl-E collapses");
        rows.push(DiffRow {
            spans: vec![span(
                clip_cells(&text, width, options.glyph),
                theme.on_surface_variant,
                Some(base),
                false,
            )],
            bg: Some(base),
        });
    }
    if diff.truncated() {
        let mark = structural_glyph(options.glyph, '⚠', '!');
        let text = format!(
            "{mark} preview incomplete: {} of {} diff lines",
            diff.parsed_lines, diff.total_lines
        );
        rows.push(DiffRow {
            spans: vec![span(
                clip_cells(&text, width, options.glyph),
                theme.warning,
                Some(base),
                true,
            )],
            bg: Some(base),
        });
    } else if diff.incomplete() {
        let mark = structural_glyph(options.glyph, '⚠', '!');
        let text = format!("{mark} preview incomplete: the daemon bounded this diff");
        rows.push(DiffRow {
            spans: vec![span(
                clip_cells(&text, width, options.glyph),
                theme.warning,
                Some(base),
                true,
            )],
            bg: Some(base),
        });
    }
    for row in &mut rows {
        let used: usize = row.spans.iter().map(|piece| piece.text.width()).sum();
        if used < width {
            row.spans.push(span(
                " ".repeat(width - used),
                theme.on_surface,
                row.bg,
                false,
            ));
        }
    }
    rows
}

/// Wrap at word boundaries when possible; a word longer than the row is
/// broken on grapheme boundaries. Used for headlines (commands, paths).
pub(crate) fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let text = crate::markdown::sanitize_text(text).replace('\n', " ");
    if width == 0 {
        return vec![String::new()];
    }
    let mut rows = vec![String::new()];
    for word in text.split_inclusive(' ') {
        let current = rows.last().expect("row exists").width();
        let word_width = word.trim_end().width();
        if current > 0 && current + word_width > width {
            let last = rows.last_mut().expect("row exists");
            let trimmed = last.trim_end().len();
            last.truncate(trimmed);
            rows.push(String::new());
        }
        if word_width > width {
            for piece in wrap_cells(word, width) {
                let last = rows.last_mut().expect("row exists");
                if !last.is_empty() {
                    rows.push(String::new());
                }
                rows.last_mut().expect("row exists").push_str(&piece);
            }
        } else {
            rows.last_mut().expect("row exists").push_str(word);
        }
    }
    for row in &mut rows {
        let trimmed = row.trim_end().len();
        row.truncate(trimmed);
    }
    rows
}

/// Paint diff rows into a rectangle, starting at row `start`. This is the
/// island entry point for modal surfaces (the approval gate preview).
#[allow(dead_code)] // Reusable by the gate modal (lane TA); the transcript card uses `diff_rows`.
pub(crate) fn paint_diff(surface: &mut Surface<'_>, rect: Rect, rows: &[DiffRow], start: usize) {
    for (offset, row) in rows.iter().skip(start).take(rect.h).enumerate() {
        let y = rect.y + offset;
        if let Some(bg) = row.bg {
            surface.fill(
                Rect::new(rect.x, y, rect.w, 1),
                CellStyle {
                    bg,
                    ..CellStyle::default()
                },
            );
        }
        let styles: Vec<(String, CellStyle)> = row
            .spans
            .iter()
            .map(|piece| {
                (
                    piece.text.clone(),
                    CellStyle {
                        fg: piece.fg,
                        bg: piece.bg.or(row.bg).unwrap_or(Color::Reset),
                        bold: piece.bold,
                        italic: piece.italic,
                        underline: piece.underline,
                        strike: piece.strike,
                    },
                )
            })
            .collect();
        let runs: Vec<(&str, CellStyle)> = styles
            .iter()
            .map(|(text, style)| (text.as_str(), *style))
            .collect();
        surface.runs(rect.x, y, rect.w, &runs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::CellState;

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn options(width: usize, glyph: GlyphTier) -> DiffOptions {
        DiffOptions {
            width,
            glyph,
            surface: theme().surface_container_low,
            file_headers: true,
            bodies: true,
            max_rows: None,
        }
    }

    fn text(rows: &[DiffRow]) -> Vec<String> {
        rows.iter()
            .map(|row| row.spans.iter().map(|s| s.text.as_str()).collect())
            .collect()
    }

    const GIT_DIFF: &str = "diff --git a/src/lib.rs b/src/lib.rs\nindex 1111111..2222222 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,3 +10,4 @@ fn answer()\n context one\n-old value\n+new value\n+extra value\n context two\n";

    #[test]
    fn parses_git_header_hunks_numbers_and_counts() {
        let diff = parse_unified_diff(GIT_DIFF);
        assert_eq!(diff.files.len(), 1);
        let file = &diff.files[0];
        assert_eq!(file.new_path.as_deref(), Some("src/lib.rs"));
        assert_eq!(file.old_path.as_deref(), Some("src/lib.rs"));
        assert_eq!((file.additions, file.deletions), (2, 1));
        assert_eq!(file.hunks.len(), 1);
        let hunk = &file.hunks[0];
        assert_eq!(hunk.section, "fn answer()");
        assert!(!hunk.incomplete);
        let numbers: Vec<_> = hunk
            .lines
            .iter()
            .map(|line| (line.kind, line.old_no, line.new_no))
            .collect();
        assert_eq!(
            numbers,
            vec![
                (DiffLineKind::Context, Some(10), Some(10)),
                (DiffLineKind::Remove, Some(11), None),
                (DiffLineKind::Add, None, Some(11)),
                (DiffLineKind::Add, None, Some(12)),
                (DiffLineKind::Context, Some(12), Some(13)),
            ]
        );
        assert_eq!(file.line_range(), Some((10, 13)));
    }

    #[test]
    fn a_lone_plus_plus_plus_header_is_never_counted_as_an_addition() {
        let diff = parse_unified_diff("+++ a/file\n+added\n-removed");
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].new_path.as_deref(), Some("file"));
        assert_eq!((diff.additions(), diff.deletions()), (1, 1));
    }

    #[test]
    fn bare_signed_lines_form_one_implicit_hunk_without_numbers() {
        let diff = parse_unified_diff("+one\n+two\n-old");
        assert_eq!(diff.files.len(), 1);
        assert_eq!((diff.additions(), diff.deletions()), (2, 1));
        assert!(diff.files[0]
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .all(|line| line.old_no.is_none() && line.new_no.is_none()));
        assert!(!diff.incomplete());
    }

    #[test]
    fn removed_line_that_looks_like_a_header_stays_content_inside_a_counted_hunk() {
        let diff = parse_unified_diff(
            "--- a/x\n+++ b/x\n@@ -1,2 +1,1 @@\n--- not a header\n+++ still content\n",
        );
        let file = &diff.files[0];
        assert_eq!(diff.files.len(), 1);
        assert_eq!((file.additions, file.deletions), (1, 1));
        assert_eq!(file.hunks[0].lines[0].text, "-- not a header");
        assert!(file.hunks[0].incomplete, "one old line is missing");
    }

    #[test]
    fn multi_file_add_delete_rename_and_binary_are_classified() {
        let source = "--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hello\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\ndiff --git a/old.rs b/new.rs\nrename from old.rs\nrename to new.rs\ndiff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n";
        let diff = parse_unified_diff(source);
        let changes: Vec<_> = diff.files.iter().map(|f| f.change).collect();
        assert_eq!(
            changes,
            vec![
                FileChange::Added,
                FileChange::Deleted,
                FileChange::Renamed,
                FileChange::Binary
            ]
        );
        assert_eq!(diff.files[0].display_path(GlyphTier::Ascii), "new.txt");
        assert_eq!(diff.files[1].display_path(GlyphTier::Ascii), "gone.txt");
        assert_eq!(
            diff.files[2].display_path(GlyphTier::Ascii),
            "old.rs -> new.rs"
        );
        assert_eq!(
            diff.files[2].display_path(GlyphTier::UnicodeSafe),
            "old.rs → new.rs"
        );
    }

    #[test]
    fn truncated_hunk_is_flagged_and_rendered_as_incomplete() {
        let diff = parse_unified_diff("@@ -1,5 +1,5 @@\n a\n-b\n+c");
        assert!(diff.incomplete());
        let rows = text(&diff_rows(&diff, options(80, GlyphTier::Ascii), &theme()));
        assert!(
            rows.iter().any(|row| row.contains("preview incomplete")),
            "{rows:#?}"
        );
    }

    #[test]
    fn no_newline_marker_is_preserved_as_visible_metadata() {
        let diff = parse_unified_diff("@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+b\n");
        let rows = text(&diff_rows(&diff, options(80, GlyphTier::Ascii), &theme()));
        assert!(
            rows.iter()
                .any(|row| row.contains("\\ No newline at end of file")),
            "{rows:#?}"
        );
    }

    #[test]
    fn wide_rows_show_both_line_number_columns_and_signs() {
        let diff = parse_unified_diff(GIT_DIFF);
        let rows = text(&diff_rows(
            &diff,
            options(100, GlyphTier::UnicodeSafe),
            &theme(),
        ));
        assert!(rows[0].starts_with("src/lib.rs"), "{rows:#?}");
        assert!(rows[0].trim_end().ends_with("+2 -1  L10-13"), "{rows:#?}");
        assert!(rows[1].starts_with("@@ -10,3 +10,4 @@ fn answer()"));
        assert!(rows[2].starts_with("10 10  context one"), "{rows:#?}");
        assert!(rows[3].starts_with("11    -old value"), "{rows:#?}");
        assert!(rows[4].starts_with("   11 +new value"), "{rows:#?}");
        assert!(rows.iter().all(|row| row.width() == 100), "{rows:#?}");
    }

    #[test]
    fn narrow_rows_use_one_number_column_then_none_and_wrap_with_signs() {
        let diff = parse_unified_diff(GIT_DIFF);
        let rows = text(&diff_rows(&diff, options(40, GlyphTier::Ascii), &theme()));
        assert!(
            rows.iter().any(|row| row.starts_with("11 -old value")),
            "{rows:#?}"
        );
        assert!(
            !rows[0].contains("L10"),
            "range is dropped first: {rows:#?}"
        );

        let long = format!("@@ -1 +1 @@\n+{}", "x".repeat(50));
        let rows = text(&diff_rows(
            &parse_unified_diff(&long),
            options(20, GlyphTier::Ascii),
            &theme(),
        ));
        let content: Vec<_> = rows.iter().filter(|row| row.contains('x')).collect();
        assert!(content.len() >= 3, "{rows:#?}");
        assert!(content.iter().all(|row| row.starts_with('+')), "{rows:#?}");
        assert!(rows.iter().all(|row| row.width() <= 20), "{rows:#?}");
    }

    #[test]
    fn row_budget_counts_hidden_rows_instead_of_dropping_them_silently() {
        let mut source = String::from("@@ -1,30 +1,30 @@\n");
        for index in 0..30 {
            source.push_str(&format!(" line {index}\n"));
        }
        let mut opts = options(80, GlyphTier::Ascii);
        opts.max_rows = Some(5);
        let rows = text(&diff_rows(&parse_unified_diff(&source), opts, &theme()));
        assert!(
            rows.iter().any(|row| row.contains("26 more diff rows")),
            "{rows:#?}"
        );
    }

    #[test]
    fn parse_cap_states_true_totals_instead_of_materializing_everything() {
        let mut source = String::from("@@ -1,2 +1,2 @@\n a\n-b\n");
        for index in 0..(MAX_DIFF_LINES + 100) {
            source.push_str(&format!("+line {index}\n"));
        }
        let diff = parse_unified_diff(&source);
        assert_eq!(diff.parsed_lines, MAX_DIFF_LINES);
        assert_eq!(diff.total_lines, MAX_DIFF_LINES + 103);
        assert!(diff.truncated());
        // A cut inside a hunk with declared lengths is flagged as well.
        let cut_hunk = parse_unified_diff("@@ -1,10 +1,10 @@\n a\n-b\n+c\n");
        assert!(cut_hunk.incomplete());
        let mut opts = options(80, GlyphTier::Ascii);
        opts.max_rows = Some(5);
        let rows = text(&diff_rows(&diff, opts, &theme()));
        assert!(
            rows.iter().any(|row| row.contains(&format!(
                "{} of {} diff lines",
                MAX_DIFF_LINES,
                MAX_DIFF_LINES + 103
            ))),
            "{rows:#?}"
        );
        // Under the cap nothing is reported as truncated.
        let small = parse_unified_diff(GIT_DIFF);
        assert!(!small.truncated());
        assert_eq!(small.total_lines, small.parsed_lines);
    }

    #[test]
    fn file_header_fits_the_narrowest_width_and_keeps_the_totals() {
        let diff = parse_unified_diff(GIT_DIFF);
        let rows = text(&diff_rows(&diff, options(16, GlyphTier::Ascii), &theme()));
        assert!(
            rows.iter().all(|row| row.width() <= 16),
            "row overflows a 16-cell surface: {rows:#?}"
        );
        // The +adds -deletes fact survives; the path yields to it.
        assert!(rows.iter().any(|row| row.contains("+2 -1")), "{rows:#?}");
    }

    #[test]
    fn ascii_and_monochrome_keep_signs_and_never_emit_structural_unicode() {
        let diff =
            parse_unified_diff("--- a/x\n+++ b/y\n@@ -1,2 +1,2 @@\n-a\n+b\n@@ -9,9 +9,9 @@\n c");
        let rows = text(&diff_rows(&diff, options(60, GlyphTier::Ascii), &theme()));
        let joined = rows.join("\n");
        assert!(joined.is_ascii(), "{joined}");
        assert!(joined.contains("-a") && joined.contains("+b"), "{joined}");
    }

    #[test]
    fn wrapped_cjk_emoji_hunk_rows_align_signs_and_numbers() {
        let source = format!(
            "@@ -99,1 +100,1 @@\n-{}\n+{}",
            "界👩🏽‍💻".repeat(20),
            "界👩🏽‍💻".repeat(20)
        );
        let diff = parse_unified_diff(&source);
        assert!(!diff.incomplete());
        for (width, prefix) in [(48, " 99     -"), (28, " 99 -"), (12, "-")] {
            let rows = text(&diff_rows(
                &diff,
                options(width, GlyphTier::Ascii),
                &theme(),
            ));
            assert!(
                rows.iter().all(|row| row.width() <= width),
                "{width}: {rows:?}"
            );
            assert!(
                rows.iter().any(|row| row.starts_with(prefix)),
                "{width}: {rows:?}"
            );
            let minus_rows: Vec<_> = rows.iter().filter(|row| row.contains("👩🏽‍💻")).collect();
            assert!(minus_rows.len() >= 2, "{width}: {rows:?}");
        }
    }

    #[test]
    fn ascii_overflow_notice_uses_only_ascii_interface_markers() {
        let diff = parse_unified_diff("@@ -1,4 +1,4 @@\n-a\n+b\n-c\n+d");
        let mut opts = options(80, GlyphTier::Ascii);
        opts.max_rows = Some(1);
        let rows = text(&diff_rows(&diff, opts, &theme()));
        let notice = rows
            .iter()
            .find(|row| row.contains("more diff rows"))
            .unwrap();
        assert!(notice.is_ascii(), "{notice:?}");
        assert!(notice.contains("-"), "{notice:?}");
    }

    #[test]
    fn narrow_numbered_hunks_keep_all_rows_inside_the_measure() {
        let diff = parse_unified_diff("@@ -999999,2 +999999,2 @@\n-界👩🏽‍💻\n+界👩🏽‍💻\n context");
        for width in 1..=60 {
            let rows = text(&diff_rows(
                &diff,
                options(width, GlyphTier::Ascii),
                &theme(),
            ));
            assert!(
                rows.iter().all(|row| row.width() <= width),
                "width {width}: {rows:?}"
            );
        }
    }

    #[test]
    fn collapsed_bodies_keep_only_file_headers() {
        let mut opts = options(80, GlyphTier::Ascii);
        opts.bodies = false;
        let rows = text(&diff_rows(&parse_unified_diff(GIT_DIFF), opts, &theme()));
        assert_eq!(rows.len(), 1, "{rows:#?}");
        assert!(rows[0].contains("+2 -1"));
    }

    #[test]
    fn diff_signs_paint_the_role_inks_on_the_role_washes() {
        let theme = theme();
        let rows = diff_rows(
            &parse_unified_diff(GIT_DIFF),
            options(80, GlyphTier::Ascii),
            &theme,
        );
        let added = rows
            .iter()
            .find(|row| row.spans.iter().any(|s| s.text == "+"))
            .expect("added row");
        let removed = rows
            .iter()
            .find(|row| row.spans.iter().any(|s| s.text == "-"))
            .expect("removed row");
        // The sign glyphs carry the load-validated diff inks, and their rows
        // wash with the paired wash roles — not runtime-synthesized tints.
        let add_sign = added.spans.iter().find(|s| s.text == "+").expect("sign");
        assert_eq!(add_sign.fg, theme.diff_added_ink);
        assert_eq!(add_sign.bg, Some(theme.diff_added_wash));
        assert_eq!(added.bg, Some(theme.diff_added_wash));
        let remove_sign = removed.spans.iter().find(|s| s.text == "-").expect("sign");
        assert_eq!(remove_sign.fg, theme.diff_removed_ink);
        assert_eq!(remove_sign.bg, Some(theme.diff_removed_wash));
        assert_eq!(removed.bg, Some(theme.diff_removed_wash));
        // The hunk header rides the diff_hunk role, never secondary.
        let hunk = rows
            .iter()
            .find(|row| row.spans.iter().any(|s| s.text.starts_with("@@")))
            .expect("hunk header row");
        assert_eq!(hunk.spans[0].fg, theme.diff_hunk);
    }

    #[test]
    fn paint_diff_writes_rows_into_a_surface_rect() {
        let rows = diff_rows(
            &parse_unified_diff(GIT_DIFF),
            options(40, GlyphTier::Ascii),
            &theme(),
        );
        let mut buffer = vec![vec![CellState::default(); 44]; 10];
        {
            let mut surface = Surface::new(&mut buffer, 44, GlyphTier::Ascii);
            paint_diff(&mut surface, Rect::new(2, 1, 40, 6), &rows, 0);
        }
        let painted = crate::picker::surface_text(&buffer, Rect::new(2, 1, 40, 6)).join("\n");
        assert!(painted.contains("src/lib.rs"), "{painted}");
        assert!(painted.contains("-old value"), "{painted}");
    }
}

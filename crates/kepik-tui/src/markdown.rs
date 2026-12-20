use crate::state::{RenderLine, StyledSpan};
use crate::theme::Theme;
use crossterm::style::Color;
use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Number of cells used when a source tab reaches the terminal renderer.
/// Keeping this here (rather than relying on a terminal's tab stops) makes
/// wrapping deterministic across terminals.
const TAB_WIDTH: usize = 4;

/// A small, terminal-safe inline Markdown node.  `link` is metadata only: the
/// basic renderer deliberately displays the label and never emits a terminal
/// hyperlink.  A future capability-aware renderer can use it without parsing
/// the source again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlock {
    Paragraph(Vec<TextSpan>),
    BlankLine,
    Heading(u8, Vec<TextSpan>),
    Quote(Vec<TextSpan>),
    /// A top-level unordered item.  This variant is retained for callers that
    /// used the original parser API.
    ListItem(Vec<TextSpan>),
    OrderedListItem(usize, Vec<TextSpan>),
    /// An item whose indentation or marker style is significant.
    NestedListItem {
        depth: usize,
        ordered: bool,
        number: Option<usize>,
        spans: Vec<TextSpan>,
    },
    Table {
        headers: Vec<Vec<TextSpan>>,
        rows: Vec<Vec<Vec<TextSpan>>>,
    },
    CodeBlock(Option<String>, String),
    Rule,
}

/// Result of parsing a streaming response.  `open_source` is the exact
/// uncommitted tail (after terminal sanitisation), and must be appended to the
/// next response delta rather than thrown away.  This keeps an open fence,
/// delimiter, or line out of the committed projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownStream {
    pub committed: Vec<MarkdownBlock>,
    pub open_source: String,
}

/// Replace terminal controls while retaining all ordinary content.  Newlines
/// are structural and tabs are expanded so a control cannot move the cursor or
/// make width accounting terminal-dependent.  This is intentionally done at
/// the presentation boundary; daemon/journal payloads remain untouched.
pub fn sanitize_text(text: &str) -> String {
    normalized_text(text).into_owned()
}

fn normalized_text(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|ch| ch != '\n' && ch.is_control()) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
        }
        append_sanitized_char(&mut out, ch);
    }
    Cow::Owned(out)
}

fn append_sanitized_char(out: &mut String, ch: char) {
    match ch {
        '\r' | '\n' => out.push('\n'),
        '\t' => out.extend(std::iter::repeat_n(' ', TAB_WIDTH)),
        c if c.is_control() => out.push('\u{fffd}'),
        c => out.push(c),
    }
}

pub fn parse_inline(text: &str) -> Vec<TextSpan> {
    parse_inline_segment(&normalized_text(text))
}

/// All callers pass segments of already normalized text.
fn parse_inline_segment(text: &str) -> Vec<TextSpan> {
    if !text.is_empty()
        && !text
            .bytes()
            .any(|b| matches!(b, b'\\' | b'`' | b'[' | b'*' | b'_' | b'~'))
    {
        return vec![TextSpan {
            text: text.to_owned(),
            ..empty_span()
        }];
    }
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut index = 0;

    let flush_plain = |spans: &mut Vec<TextSpan>, plain: &mut String| {
        if !plain.is_empty() {
            push_span(
                spans,
                std::mem::take(plain),
                false,
                false,
                false,
                false,
                None,
            );
        }
    };

    while index < text.len() {
        let remainder = &text[index..];

        // Backslash escapes are handled before delimiter recognition.  Only
        // punctuation is escapable; a backslash before a letter remains text.
        if let Some(stripped) = remainder.strip_prefix('\\') {
            let mut escaped = stripped.chars();
            if let Some(next) = escaped.next() {
                if next.is_ascii_punctuation() {
                    plain.push(next);
                    index += 1 + next.len_utf8();
                    continue;
                }
            }
        }

        // Code spans use a matching run of backticks.  Their contents are not
        // recursively interpreted as Markdown.
        if remainder.starts_with('`') {
            let run = remainder.bytes().take_while(|b| *b == b'`').count();
            if let Some(end) = find_backtick_close(&remainder[run..], run) {
                flush_plain(&mut spans, &mut plain);
                let mut code = remainder[run..run + end].to_string();
                if code.len() >= 2 && code.starts_with(' ') && code.ends_with(' ') {
                    code = code[1..code.len() - 1].to_string();
                }
                push_span(&mut spans, code, false, false, true, false, None);
                index += run + end + run;
                continue;
            }
        }

        // Images are represented by their alt text.  Displaying the URL is not
        // useful in the transcript and avoids accidental terminal actions.
        let image = remainder.starts_with("![");
        if remainder.starts_with('[') || image {
            let label_start = usize::from(image);
            if let Some(close_label) = remainder[label_start + 1..].find(']') {
                let close_label = label_start + 1 + close_label;
                let after = &remainder[close_label + 1..];
                if let Some((destination, tail)) = after
                    .strip_prefix('(')
                    .and_then(|text| text.split_once(')'))
                {
                    let label = &remainder[label_start + 1..close_label];
                    flush_plain(&mut spans, &mut plain);
                    let destination = sanitize_link_destination(destination);
                    push_span(
                        &mut spans,
                        label.to_owned(),
                        false,
                        false,
                        false,
                        false,
                        Some(destination),
                    );
                    // Advance in the source, independently of label or URL sanitization.
                    index = text.len() - tail.len();
                    continue;
                }
            }
        }

        let (delimiter, bold, italic, strike) = if remainder.starts_with("***") {
            ("***", true, true, false)
        } else if remainder.starts_with("___") {
            ("___", true, true, false)
        } else if remainder.starts_with("**") {
            ("**", true, false, false)
        } else if remainder.starts_with("__") {
            ("__", true, false, false)
        } else if remainder.starts_with("~~") {
            ("~~", false, false, true)
        } else if remainder.starts_with('*') {
            ("*", false, true, false)
        } else if remainder.starts_with('_') && underscore_can_open(text, index) {
            ("_", false, true, false)
        } else {
            if let Some(ch) = remainder.chars().next() {
                plain.push(ch);
                index += ch.len_utf8();
            }
            continue;
        };

        if let Some(close) = find_closing_delimiter(&remainder[delimiter.len()..], delimiter) {
            // A marker next to whitespace is not an opening emphasis marker.
            // Treating it as text prevents surprising styling in prose such as
            // "* item" when a list was not recognised by the block parser.
            let inner = &remainder[delimiter.len()..delimiter.len() + close];
            if !inner.is_empty() && !inner.chars().all(char::is_whitespace) {
                flush_plain(&mut spans, &mut plain);
                let mut inner_spans = parse_inline_segment(inner);
                for span in &mut inner_spans {
                    if !span.code {
                        span.bold |= bold;
                        span.italic |= italic;
                        span.strike |= strike;
                    }
                }
                spans.extend(inner_spans);
                index += delimiter.len() + close + delimiter.len();
                continue;
            }
        }

        plain.push_str(delimiter);
        index += delimiter.len();
    }

    flush_plain(&mut spans, &mut plain);
    if spans.is_empty() {
        spans.push(empty_span());
    }
    spans
}

fn empty_span() -> TextSpan {
    TextSpan {
        text: String::new(),
        bold: false,
        italic: false,
        code: false,
        strike: false,
        link: None,
    }
}

fn push_span(
    spans: &mut Vec<TextSpan>,
    text: String,
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
    link: Option<String>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.bold == bold
            && last.italic == italic
            && last.code == code
            && last.strike == strike
            && last.link == link
        {
            last.text.push_str(&text);
            return;
        }
    }
    spans.push(TextSpan {
        text,
        bold,
        italic,
        code,
        strike,
        link,
    });
}

fn find_backtick_close(text: &str, run: usize) -> Option<usize> {
    let mut offset = 0;
    while offset < text.len() {
        let found = text[offset..].find('`')?;
        let position = offset + found;
        let count = text[position..].bytes().take_while(|b| *b == b'`').count();
        if count == run {
            return Some(position);
        }
        offset = position + count.max(1);
    }
    None
}

fn find_closing_delimiter(text: &str, delimiter: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(found) = text[offset..].find(delimiter) {
        let position = offset + found;
        if position == 0
            || !text
                .as_bytes()
                .get(position - 1)
                .is_some_and(|b| *b == b'\\')
        {
            return Some(position);
        }
        offset = position + delimiter.len();
    }
    None
}

fn underscore_can_open(text: &str, index: usize) -> bool {
    let before = text[..index].chars().next_back();
    let after = text[index + 1..].chars().next();
    !(before.is_some_and(|c| c.is_alphanumeric()) && after.is_some_and(|c| c.is_alphanumeric()))
}

fn sanitize_link_destination(destination: &str) -> String {
    destination
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect()
}

/// Parse bounded, terminal-safe Markdown.  This intentionally keeps the
/// source model small, but handles the blocks used in streamed assistant
/// responses: paragraphs/newlines, ATX headings, fenced and indented code,
/// quotes, ordered/unordered/nested lists, rules, links, and GFM tables.
pub fn parse_markdown(text: &str) -> Vec<MarkdownBlock> {
    let normalized = normalized_text(text);
    parse_normalized_markdown(&normalized)
}

fn parse_normalized_markdown(text: &str) -> Vec<MarkdownBlock> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    // A terminal newline terminates the previous line; it is not itself an
    // empty paragraph.  Two newlines still produce one BlankLine.
    if lines.last() == Some(&"") {
        lines.pop();
    }

    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            blocks.push(MarkdownBlock::BlankLine);
            i += 1;
            continue;
        }

        if let Some((marker, marker_len, language)) = opening_fence(line) {
            let mut code = Vec::new();
            let mut closed = false;
            i += 1;
            while i < lines.len() {
                if closing_fence(lines[i], marker, marker_len) {
                    closed = true;
                    i += 1;
                    break;
                }
                code.push(lines[i]);
                i += 1;
            }
            // An incomplete fence is still represented as code, with its
            // contents intact.  parse_markdown_stream exposes the tail to a
            // caller that wants to defer painting it until finalisation.
            let _ = closed;
            blocks.push(MarkdownBlock::CodeBlock(language, code.join("\n")));
            continue;
        }

        // Four-space indented code is a useful fallback for Markdown emitted
        // by older providers that do not use fences.
        // Deeply indented markers extend an existing list, but do not turn
        // standalone indented code such as `    - literal` into a list.
        let continues_list = matches!(
            blocks.last(),
            Some(
                MarkdownBlock::ListItem(_)
                    | MarkdownBlock::OrderedListItem(..)
                    | MarkdownBlock::NestedListItem { .. }
            )
        );
        if is_indented_code(line) && !(continues_list && list_marker(line).is_some()) {
            let mut code = Vec::new();
            while i < lines.len() {
                let current = lines[i];
                if current.trim().is_empty() {
                    code.push("");
                    i += 1;
                } else if is_indented_code(current) {
                    code.push(dedent_code_line(current));
                    i += 1;
                } else {
                    break;
                }
            }
            while code.last() == Some(&"") {
                code.pop();
            }
            blocks.push(MarkdownBlock::CodeBlock(None, code.join("\n")));
            continue;
        }

        if let Some((level, content)) = heading_line(line) {
            blocks.push(MarkdownBlock::Heading(level, parse_inline_segment(content)));
            i += 1;
            continue;
        }

        // Setext headings are only recognised when the underline is not a
        // horizontal rule by itself.
        if i + 1 < lines.len() {
            if let Some(level) = setext_level(lines[i + 1]) {
                blocks.push(MarkdownBlock::Heading(
                    level,
                    parse_inline_segment(line.trim()),
                ));
                i += 2;
                continue;
            }
        }

        if is_rule(line) {
            blocks.push(MarkdownBlock::Rule);
            i += 1;
            continue;
        }

        if let Some((depth, ordered, number, content)) = list_marker(line) {
            let spans = parse_inline_segment(content);
            if depth == 0 && !ordered {
                blocks.push(MarkdownBlock::ListItem(spans));
            } else if depth == 0 {
                blocks.push(MarkdownBlock::OrderedListItem(number.unwrap_or(1), spans));
            } else {
                blocks.push(MarkdownBlock::NestedListItem {
                    depth,
                    ordered,
                    number,
                    spans,
                });
            }
            i += 1;
            continue;
        }

        if let Some(content) = quote_line(line) {
            blocks.push(MarkdownBlock::Quote(parse_inline_segment(content)));
            i += 1;
            continue;
        }

        if i + 1 < lines.len() && is_table_separator(lines[i + 1]) {
            let header = table_row(line);
            if !header.is_empty() {
                let mut rows = Vec::new();
                i += 2;
                while i < lines.len() {
                    let row = table_row(lines[i]);
                    if row.is_empty() {
                        break;
                    }
                    rows.push(
                        row.into_iter()
                            .map(|cell| parse_inline_segment(&cell))
                            .collect(),
                    );
                    i += 1;
                }
                let headers = header
                    .into_iter()
                    .map(|cell| parse_inline_segment(&cell))
                    .collect();
                blocks.push(MarkdownBlock::Table { headers, rows });
                continue;
            }
        }

        // A paragraph is a block, not a line.  Keeping embedded newlines in a
        // single span lets the renderer preserve source spacing while still
        // allowing terminal wrapping.
        let start = i;
        i += 1;
        while i < lines.len() {
            let next = lines[i];
            if next.trim().is_empty()
                || opening_fence(next).is_some()
                || heading_line(next).is_some()
                || is_rule(next)
                || list_marker(next).is_some()
                || quote_line(next).is_some()
                || is_indented_code(next)
                || (i + 1 < lines.len() && is_table_separator(lines[i + 1]))
            {
                break;
            }
            // A setext underline belongs to the preceding paragraph.
            if setext_level(next).is_some() {
                break;
            }
            i += 1;
        }
        let content = lines[start..i].join("\n");
        blocks.push(MarkdownBlock::Paragraph(parse_inline_segment(&content)));
    }

    blocks
}

/// Parse a delta without committing the final physical line or an open code
/// fence.  This gives the reducer a cheap, deterministic streaming boundary:
/// committed blocks are never reparsed just because another token arrived.
pub fn parse_markdown_stream(text: &str, final_chunk: bool) -> MarkdownStream {
    let normalized = normalized_text(text);
    if final_chunk || normalized.is_empty() {
        return MarkdownStream {
            committed: parse_normalized_markdown(&normalized),
            open_source: String::new(),
        };
    }

    if let Some(start) = unclosed_fence_start(&normalized) {
        return MarkdownStream {
            committed: parse_normalized_markdown(&normalized[..start]),
            open_source: normalized[start..].to_string(),
        };
    }

    // A completed fence can safely commit even when its closing line does not
    // have a trailing newline.  Other final lines remain open until the next
    // delta or explicit finalisation.
    let last_line = normalized.rsplit('\n').next().unwrap_or_default();
    if has_fence(&normalized) && is_any_fence_close(last_line) {
        return MarkdownStream {
            committed: parse_normalized_markdown(&normalized),
            open_source: String::new(),
        };
    }

    if let Some(last_newline) = normalized.rfind('\n') {
        let start = last_newline + 1;
        MarkdownStream {
            committed: parse_normalized_markdown(&normalized[..start]),
            open_source: normalized[start..].to_string(),
        }
    } else {
        MarkdownStream {
            committed: Vec::new(),
            open_source: normalized.into_owned(),
        }
    }
}

fn has_fence(text: &str) -> bool {
    text.lines().any(|line| opening_fence(line).is_some())
}

fn unclosed_fence_start(text: &str) -> Option<usize> {
    let mut offset = 0;
    let mut open: Option<(char, usize, usize)> = None;
    for segment in text.split_inclusive('\n') {
        let line = segment.strip_suffix('\n').unwrap_or(segment);
        if let Some((marker, length, _)) = open {
            if closing_fence(line, marker, length) {
                open = None;
            }
        } else if let Some((marker, length, _)) = opening_fence(line) {
            open = Some((marker, length, offset));
        }
        offset += segment.len();
    }
    open.map(|(_, _, start)| start)
}

fn opening_fence(line: &str) -> Option<(char, usize, Option<String>)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let marker = rest.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let length = rest.chars().take_while(|c| *c == marker).count();
    if length < 3 {
        return None;
    }
    let info = rest[marker.len_utf8() * length..].trim();
    // Backtick fences may not have a backtick in their info string.
    if marker == '`' && info.contains('`') {
        return None;
    }
    let language = info.split_whitespace().next().map(str::to_string);
    Some((marker, length, language))
}

fn closing_fence(line: &str, marker: char, minimum: usize) -> bool {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let length = rest.chars().take_while(|c| *c == marker).count();
    length >= minimum && rest[length * marker.len_utf8()..].trim().is_empty()
}

fn is_any_fence_close(line: &str) -> bool {
    // A bare fence is both syntactically valid as an opener and as a closer.
    // The stream boundary is reached only after a complete closing marker;
    // checking the closing grammar directly avoids treating ` ``` ` as an
    // opener merely because it has no info string.
    closing_fence(line, '`', 3) || closing_fence(line, '~', 3)
}

fn heading_line(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start_matches(' ');
    let count = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&count) || trimmed.chars().nth(count) != Some(' ') {
        return None;
    }
    let mut content = trimmed[count..].trim_start();
    while content.ends_with('#') {
        let without = content[..content.len() - 1].trim_end();
        if without.len() == content.len() - 1 {
            break;
        }
        content = without;
    }
    Some((count as u8, content))
}

fn setext_level(line: &str) -> Option<u8> {
    let t = line.trim();
    if !t.is_empty() && t.chars().all(|c| c == '=') {
        Some(1)
    } else if !t.is_empty() && t.chars().all(|c| c == '-') {
        Some(2)
    } else {
        None
    }
}

fn is_rule(line: &str) -> bool {
    let t = line.trim();
    for marker in ['-', '*', '_'] {
        let count = t.chars().filter(|c| *c == marker).count();
        if count >= 3 && t.chars().all(|c| c == marker || c.is_whitespace()) {
            return true;
        }
    }
    false
}

fn list_marker(line: &str) -> Option<(usize, bool, Option<usize>, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 80 {
        return None;
    }
    let rest = &line[indent..];
    let marker_len = if rest.starts_with("- ") || rest.starts_with("+ ") || rest.starts_with("* ") {
        Some(2)
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") ")) {
            Some(digits + 2)
        } else {
            None
        }
    }?;
    let ordered = rest.chars().next().is_some_and(|c| c.is_ascii_digit());
    let number = ordered.then(|| rest[..marker_len - 2].parse::<usize>().unwrap_or(1));
    let depth = indent / 2;
    Some((depth, ordered, number, rest[marker_len..].trim_start()))
}

fn quote_line(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    let rest = trimmed.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn is_indented_code(line: &str) -> bool {
    line.len() - line.trim_start_matches(' ').len() >= TAB_WIDTH
}

fn dedent_code_line(line: &str) -> &str {
    line.get(TAB_WIDTH..).unwrap_or("")
}

fn table_row(line: &str) -> Vec<String> {
    if !line.contains('|') {
        return Vec::new();
    }
    let mut source = line.trim();
    if source.starts_with('|') {
        source = &source[1..];
    }
    if source.ends_with('|') && !source.ends_with("\\|") {
        source = &source[..source.len() - 1];
    }
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut escaped = false;
    for ch in source.chars() {
        if ch == '|' && !escaped {
            cells.push(cell.trim().replace("\\|", "|"));
            cell.clear();
        } else {
            escaped = ch == '\\' && !escaped;
            cell.push(ch);
            if ch != '\\' {
                escaped = false;
            }
        }
    }
    cells.push(cell.trim().replace("\\|", "|"));
    cells
}

fn is_table_separator(line: &str) -> bool {
    let cells = table_row(line);
    !cells.is_empty()
        && line.contains('|')
        && cells.iter().all(|cell| {
            let cell = cell.trim();
            let body = cell.trim_matches(':');
            !body.is_empty() && body.chars().all(|c| c == '-')
        })
}

pub fn spans_to_styled(
    spans: &[TextSpan],
    default_fg: Color,
    default_bg: Option<Color>,
    theme: &Theme,
) -> Vec<StyledSpan> {
    let mut styled = Vec::with_capacity(spans.len());
    for span in spans {
        // M3 Expressive rank 4: a link is the accent role WITH a real
        // underline — never the primary action ink, and never color-only.
        let (fg, bg, underline) = if span.code {
            (theme.accent, Some(theme.surface_container_low), false)
        } else if span.link.is_some() {
            (theme.accent, default_bg, true)
        } else {
            (default_fg, default_bg, false)
        };
        styled.push(StyledSpan {
            text: span.text.clone(),
            fg,
            bg,
            bold: span.bold,
            italic: span.italic,
            underline,
            // Real strikethrough (closes D9); the glyph+word still carries
            // the fact without the attribute.
            strike: span.strike,
        });
    }
    styled
}

pub fn render_markdown_block(
    block: &MarkdownBlock,
    max_width: usize,
    theme: &Theme,
    is_user: bool,
    lines: &mut Vec<RenderLine>,
) {
    render_markdown_block_with_glyph(
        block,
        max_width,
        theme,
        is_user,
        lines,
        crate::capability::GlyphTier::UnicodeSafe,
    );
}

pub(crate) fn render_markdown_block_with_glyph(
    block: &MarkdownBlock,
    max_width: usize,
    theme: &Theme,
    is_user: bool,
    lines: &mut Vec<RenderLine>,
    glyph: crate::capability::GlyphTier,
) {
    let bg = if is_user {
        Some(theme.primary_container)
    } else {
        None
    };
    let default_fg = if is_user {
        theme.on_primary_container
    } else {
        theme.on_surface
    };

    match block {
        MarkdownBlock::BlankLine => {
            lines.push(RenderLine {
                spans: vec![],
                is_user,
                bg,
            });
        }
        MarkdownBlock::Paragraph(spans) => {
            let wrapped_lines = wrap_spans(spans, max_width);
            for l in wrapped_lines {
                let styled_spans = spans_to_styled(&l, default_fg, bg, theme);
                lines.push(RenderLine {
                    spans: styled_spans,
                    is_user,
                    bg,
                });
            }
        }
        MarkdownBlock::Heading(level, spans) => {
            let prefix = match (level, glyph) {
                (1, crate::capability::GlyphTier::UnicodeSafe) => "■ ",
                (2, crate::capability::GlyphTier::UnicodeSafe) => "▪ ",
                (_, crate::capability::GlyphTier::UnicodeSafe) => "• ",
                _ => "# ",
            };
            let mut prefixed_spans = vec![TextSpan {
                text: prefix.into(),
                bold: true,
                italic: false,
                code: false,
                strike: false,
                link: None,
            }];
            prefixed_spans.extend(spans.clone());
            let wrapped_lines = wrap_spans(&prefixed_spans, max_width);
            for l in wrapped_lines {
                let styled_spans = spans_to_styled(&l, theme.primary, bg, theme);
                lines.push(RenderLine {
                    spans: styled_spans,
                    is_user,
                    bg,
                });
            }
        }
        MarkdownBlock::Quote(spans) => {
            let quote_prefix = crate::surface::structural_glyph(glyph, '│', '|').to_string();
            let quote_prefix = match max_width {
                0 | 1 => String::new(),
                2 | 3 => quote_prefix,
                _ => quote_prefix + " ",
            };
            let quote_width = quote_prefix.width();
            let wrapped_lines = wrap_spans(spans, max_width.saturating_sub(quote_width));
            for l in wrapped_lines {
                let mut styled_spans = vec![StyledSpan {
                    text: clip_grapheme_text(&quote_prefix, max_width),
                    fg: theme.outline,
                    bg,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                }];
                let mut content_spans = spans_to_styled(&l, theme.on_surface_variant, bg, theme);
                for s in &mut content_spans {
                    s.italic = true;
                }
                styled_spans.extend(content_spans);
                lines.push(RenderLine {
                    spans: styled_spans,
                    is_user,
                    bg,
                });
            }
        }
        MarkdownBlock::ListItem(spans) => {
            render_list_item(
                spans, 0, false, None, max_width, theme, is_user, bg, glyph, lines,
            );
        }
        MarkdownBlock::OrderedListItem(number, spans) => {
            render_list_item(
                spans,
                0,
                true,
                Some(*number),
                max_width,
                theme,
                is_user,
                bg,
                glyph,
                lines,
            );
        }
        MarkdownBlock::NestedListItem {
            depth,
            ordered,
            number,
            spans,
        } => render_list_item(
            spans, *depth, *ordered, *number, max_width, theme, is_user, bg, glyph, lines,
        ),
        MarkdownBlock::Table { headers, rows } => {
            render_table(headers, rows, max_width, theme, is_user, bg, glyph, lines);
        }
        MarkdownBlock::CodeBlock(lang, code) => {
            render_code_block(
                lang.as_deref(),
                code,
                max_width,
                theme,
                is_user,
                glyph,
                lines,
            );
        }
        MarkdownBlock::Rule => {
            let rule = crate::surface::structural_glyph(glyph, '─', '-');
            let rule_str = rule.to_string().repeat(std::cmp::min(max_width, 40));
            lines.push(RenderLine {
                spans: vec![StyledSpan {
                    text: rule_str,
                    fg: theme.outline_variant,
                    bg,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                }],
                is_user,
                bg,
            });
        }
    }
}

/// Draw a fenced code block as one complete, width-consistent box: a top
/// rule with both corners (carrying the language label when one fits), body
/// rows with a leading and trailing rail, and a bottom rule matching the box
/// width.  Every emitted row is exactly `max_width` cells (or fewer at
/// degenerate widths), so no border can wrap mid-glyph and no row overflows
/// the measure.
#[allow(clippy::too_many_arguments)]
fn render_code_block(
    lang: Option<&str>,
    code: &str,
    max_width: usize,
    theme: &Theme,
    is_user: bool,
    glyph: crate::capability::GlyphTier,
    lines: &mut Vec<RenderLine>,
) {
    if max_width == 0 {
        // A zero-cell viewport cannot hold a corner or a code cell.
        return;
    }
    let code_bg = Some(theme.surface_container_lowest);
    let (tl, tr, bl, br, hz, vt) = match glyph {
        crate::capability::GlyphTier::Ascii => ('+', '+', '+', '+', '-', '|'),
        crate::capability::GlyphTier::UnicodeSafe => ('┌', '┐', '└', '┘', '─', '│'),
    };
    let interior = max_width.saturating_sub(2);

    let push_rule = |left: char, label: Option<&str>, right: char, lines: &mut Vec<RenderLine>| {
        let mut text = String::new();
        text.push(left);
        let core = label.filter(|_| interior >= 4).and_then(|label| {
            let shown = clip_grapheme_text(&sanitize_text(label), interior - 4);
            if shown.is_empty() {
                None
            } else {
                let core_width = UnicodeWidthStr::width(shown.as_str()) + 4;
                Some((format!("{hz} {shown} {hz}"), core_width))
            }
        });
        match core {
            Some((core_text, core_width)) => {
                text.push_str(&core_text);
                text.extend(std::iter::repeat_n(hz, interior - core_width));
            }
            None => text.extend(std::iter::repeat_n(hz, interior)),
        }
        if max_width >= 2 {
            text.push(right);
        }
        lines.push(RenderLine {
            spans: vec![StyledSpan {
                text,
                fg: theme.outline_variant,
                bg: code_bg,
                bold: false,
                italic: false,
                underline: false,
                strike: false,
            }],
            is_user,
            bg: code_bg,
        });
    };
    push_rule(tl, lang, tr, lines);

    // Interior layout: the established inset is the rail plus three spaces,
    // with a matching right rail; narrow measures step the inset down before
    // giving up either rail.  Clipping and padding both use the same grapheme
    // measure as wrapping, so no body row can exceed the rails.
    let prefix = if max_width >= 7 {
        format!("{vt}   ")
    } else if max_width >= 4 {
        format!("{vt} ")
    } else {
        vt.to_string()
    };
    let prefix_cells = UnicodeWidthStr::width(prefix.as_str());
    let content_width = max_width.saturating_sub(prefix_cells + 1);
    // split, rather than lines(), preserves an intentional blank final
    // line in a fenced code block.
    for code_line in code.split('\n') {
        for wrapped in wrap_plain_text(code_line, content_width) {
            let used: usize = wrapped.graphemes(true).map(UnicodeWidthStr::width).sum();
            let mut spans = vec![StyledSpan {
                text: prefix.clone(),
                fg: theme.outline_variant,
                bg: code_bg,
                bold: false,
                italic: false,
                underline: false,
                strike: false,
            }];
            if !wrapped.is_empty() {
                spans.push(StyledSpan {
                    text: wrapped,
                    fg: theme.accent,
                    bg: code_bg,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                });
            }
            let suffix = if max_width >= 2 {
                let pad = max_width.saturating_sub(prefix_cells + used + 1);
                format!("{}{vt}", " ".repeat(pad))
            } else {
                String::new()
            };
            spans.push(StyledSpan {
                text: suffix,
                fg: theme.outline_variant,
                bg: code_bg,
                bold: false,
                italic: false,
                underline: false,
                strike: false,
            });
            lines.push(RenderLine {
                spans,
                is_user,
                bg: code_bg,
            });
        }
    }
    push_rule(bl, None, br, lines);
}

#[allow(clippy::too_many_arguments)]
fn render_list_item(
    spans: &[TextSpan],
    depth: usize,
    ordered: bool,
    number: Option<usize>,
    max_width: usize,
    theme: &Theme,
    is_user: bool,
    bg: Option<Color>,
    glyph: crate::capability::GlyphTier,
    lines: &mut Vec<RenderLine>,
) {
    let mut marker = if ordered {
        format!("{}. ", number.unwrap_or(1))
    } else {
        format!("{} ", crate::surface::structural_glyph(glyph, '•', '-'))
    };
    // Give content at least two cells where possible, so wide graphemes
    // survive. Drop indentation first, then shorten the marker itself.
    let prefix_budget = max_width.saturating_sub(if max_width >= 3 { 2 } else { 1 });
    if marker.width() > prefix_budget {
        marker.truncate(marker.trim_end().len());
        if marker.width() > prefix_budget {
            marker = if prefix_budget == 0 { "" } else { "." }.into();
        }
    }
    let indent = depth.saturating_mul(2).min(prefix_budget - marker.width());
    let marker = format!("{}{marker}", " ".repeat(indent));
    let marker_width = marker.width();
    let wrapped_lines = wrap_spans(spans, max_width.saturating_sub(marker_width));
    for (i, l) in wrapped_lines.into_iter().enumerate() {
        let prefix = if i == 0 {
            marker.clone()
        } else {
            " ".repeat(marker_width)
        };
        let mut styled_spans = vec![StyledSpan {
            text: prefix,
            fg: theme.primary,
            bg,
            bold: true,
            italic: false,
            underline: false,
            strike: false,
        }];
        styled_spans.extend(spans_to_styled(&l, theme.on_surface, bg, theme));
        lines.push(RenderLine {
            spans: styled_spans,
            is_user,
            bg,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn render_table(
    headers: &[Vec<TextSpan>],
    rows: &[Vec<Vec<TextSpan>>],
    max_width: usize,
    theme: &Theme,
    is_user: bool,
    bg: Option<Color>,
    glyph: crate::capability::GlyphTier,
    lines: &mut Vec<RenderLine>,
) {
    let mut all_rows: Vec<&[Vec<TextSpan>]> = vec![headers];
    all_rows.extend(rows.iter().map(Vec::as_slice));
    let columns = all_rows.iter().map(|row| row.len()).max().unwrap_or(0);
    if columns == 0 {
        return;
    }
    // An emitted row costs one leading rail, three cells per column (pad,
    // pad, rail) and one cell per column.  Every column keeps at least one
    // cell when the measure allows it; otherwise leading columns are shown
    // and the hidden ones get an explicit marker instead of overflowing.
    let overhead = columns * 3 + 1;
    let available = max_width.saturating_sub(overhead);
    let (tl, tm, tr, ml, mm, mr, bl, bm, br, hz, vt) = match glyph {
        crate::capability::GlyphTier::Ascii => {
            ('+', '+', '+', '+', '+', '+', '+', '+', '+', '-', '|')
        }
        crate::capability::GlyphTier::UnicodeSafe => {
            ('┌', '┬', '┐', '├', '┼', '┤', '└', '┴', '┘', '─', '│')
        }
    };
    if available >= columns {
        let widths = shrink_to_fit(natural_widths(&all_rows, columns), available);
        render_table_border(&widths, tl, tm, tr, hz, theme, is_user, bg, lines);
        render_table_row(headers, &widths, theme, is_user, bg, vt, None, lines);
        render_table_border(&widths, ml, mm, mr, hz, theme, is_user, bg, lines);
        for row in rows {
            render_table_row(row, &widths, theme, is_user, bg, vt, None, lines);
        }
        render_table_border(&widths, bl, bm, br, hz, theme, is_user, bg, lines);
        return;
    }

    // Too narrow for one cell per column: show the leading columns that fit
    // and mark the hidden ones in the last visible cell.  `visible` is the
    // largest count with 4*visible + 1 <= max_width, so a visible subset is
    // always laid out within the measure.
    let visible = (max_width.saturating_sub(1) / 4).min(columns);
    if visible == 0 {
        // Not even one column fits: emit an explicit truncation marker only,
        // clipped cell-safely to the measure.
        let marker = match glyph {
            crate::capability::GlyphTier::Ascii => format!("...+{columns}"),
            crate::capability::GlyphTier::UnicodeSafe => format!("…+{columns}"),
        };
        let text = clip_grapheme_text(&marker, max_width);
        if !text.is_empty() {
            lines.push(RenderLine {
                spans: vec![StyledSpan {
                    text,
                    fg: theme.outline,
                    bg,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                }],
                is_user,
                bg,
            });
        }
        return;
    }
    let hidden = columns - visible;
    let overflow_marker = (visible < columns).then(|| match glyph {
        crate::capability::GlyphTier::Ascii => format!("...+{hidden}"),
        crate::capability::GlyphTier::UnicodeSafe => format!("…+{hidden}"),
    });
    let visible_widths = natural_widths(&all_rows, visible);
    let visible_overhead = visible * 3 + 1;
    let widths = shrink_to_fit(visible_widths, max_width - visible_overhead);
    render_table_border(&widths, tl, tm, tr, hz, theme, is_user, bg, lines);
    render_table_row(
        headers,
        &widths,
        theme,
        is_user,
        bg,
        vt,
        overflow_marker.as_deref(),
        lines,
    );
    render_table_border(&widths, ml, mm, mr, hz, theme, is_user, bg, lines);
    for row in rows {
        render_table_row(
            row,
            &widths,
            theme,
            is_user,
            bg,
            vt,
            overflow_marker.as_deref(),
            lines,
        );
    }
    render_table_border(&widths, bl, bm, br, hz, theme, is_user, bg, lines);
}

/// Widest cell in each of the first `columns` columns, at least one cell each.
fn natural_widths(all_rows: &[&[Vec<TextSpan>]], columns: usize) -> Vec<usize> {
    let mut widths = vec![1usize; columns];
    for row in all_rows {
        for (column, cell) in row.iter().enumerate().take(columns) {
            widths[column] = widths[column].max(inline_width(cell));
        }
    }
    widths
}

/// Proportionally shrink column widths into `available` cells.  Each column
/// reserves one cell for every later column, so no column falls to zero when
/// `available` can hold one cell per column.
fn shrink_to_fit(mut widths: Vec<usize>, available: usize) -> Vec<usize> {
    let total: usize = widths.iter().sum();
    if total > available {
        let count = widths.len();
        let mut remaining = available;
        for (index, width) in widths.iter_mut().enumerate() {
            let reserve = count - index - 1;
            let share = (*width * available / total)
                .max(1)
                .min(remaining.saturating_sub(reserve));
            *width = share;
            remaining = remaining.saturating_sub(share);
        }
    }
    widths
}

#[allow(clippy::too_many_arguments)]
fn render_table_border(
    widths: &[usize],
    left: char,
    middle: char,
    right: char,
    horizontal: char,
    theme: &Theme,
    is_user: bool,
    bg: Option<Color>,
    lines: &mut Vec<RenderLine>,
) {
    let mut text = String::new();
    text.push(left);
    for (i, width) in widths.iter().enumerate() {
        text.extend(std::iter::repeat_n(horizontal, width + 2));
        text.push(if i + 1 == widths.len() { right } else { middle });
    }
    lines.push(RenderLine {
        spans: vec![StyledSpan {
            text,
            fg: theme.outline,
            bg,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        }],
        is_user,
        bg,
    });
}

#[allow(clippy::too_many_arguments)]
fn render_table_row(
    row: &[Vec<TextSpan>],
    widths: &[usize],
    theme: &Theme,
    is_user: bool,
    bg: Option<Color>,
    vertical: char,
    overflow_marker: Option<&str>,
    lines: &mut Vec<RenderLine>,
) {
    let last_column = widths.len().saturating_sub(1);
    let mut styled = vec![StyledSpan {
        text: vertical.to_string(),
        fg: theme.outline,
        bg,
        bold: false,
        italic: false,
        underline: false,
        strike: false,
    }];
    for (index, width) in widths.iter().enumerate() {
        styled.push(StyledSpan {
            text: " ".into(),
            fg: theme.outline,
            bg,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        });
        // The trailing cell of a clipped table reserves room for the marker
        // that reports the hidden columns, so the row stays within its
        // measured width.
        let marker = overflow_marker.filter(|_| index == last_column);
        let mut used = 0;
        if let Some(cell) = row.get(index) {
            let budget = match marker {
                Some(m) => width.saturating_sub(UnicodeWidthStr::width(m)),
                None => *width,
            };
            let clipped = clip_spans(cell, budget);
            styled.extend(spans_to_styled(&clipped, theme.on_surface, bg, theme));
            used = inline_width(&clipped);
        }
        if let Some(marker) = marker {
            let shown = clip_grapheme_text(marker, width.saturating_sub(used));
            if !shown.is_empty() {
                used += UnicodeWidthStr::width(shown.as_str());
                styled.push(StyledSpan {
                    text: shown,
                    fg: theme.on_surface,
                    bg,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                });
            }
        }
        if used < *width {
            styled.push(StyledSpan {
                text: " ".repeat(*width - used),
                fg: theme.on_surface,
                bg,
                bold: false,
                italic: false,
                underline: false,
                strike: false,
            });
        }
        styled.push(StyledSpan {
            text: format!(" {vertical}"),
            fg: theme.outline,
            bg,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        });
    }
    lines.push(RenderLine {
        spans: styled,
        is_user,
        bg,
    });
}

/// Sanitized display text with byte ranges back to the semantic spans. A
/// grapheme can cross a style boundary (for example, `**e**\u{301}`), so
/// segmentation must happen after joining the text, not once per span.
struct DisplayText<'a> {
    text: Cow<'a, str>,
    spans: Vec<(std::ops::Range<usize>, &'a TextSpan)>,
}

impl<'a> DisplayText<'a> {
    fn new(spans: &'a [TextSpan]) -> Self {
        if let [span] = spans {
            let text = normalized_text(&span.text);
            let ranges = if text.is_empty() {
                Vec::new()
            } else {
                vec![(0..text.len(), span)]
            };
            return Self {
                text,
                spans: ranges,
            };
        }

        let mut text = String::with_capacity(spans.iter().map(|s| s.text.len()).sum());
        let mut ranges = Vec::with_capacity(spans.len());
        let mut previous_cr = false;
        for span in spans {
            let mut source = span.text.as_str();
            if source.is_empty() {
                continue;
            }
            // A CR at the end of the last nonempty span already emitted the break.
            if previous_cr {
                source = source.strip_prefix('\n').unwrap_or(source);
            }
            previous_cr = source.ends_with('\r');
            if source.is_empty() {
                continue;
            }
            let start = text.len();
            text.push_str(&normalized_text(source));
            ranges.push((start..text.len(), span));
        }
        Self {
            text: Cow::Owned(text),
            spans: ranges,
        }
    }

    fn style_at(&self, offset: usize) -> &TextSpan {
        self.spans[self.spans.partition_point(|(range, _)| range.end <= offset)].1
    }

    fn append_range(&self, out: &mut Vec<TextSpan>, range: std::ops::Range<usize>) {
        let first = self
            .spans
            .partition_point(|(source, _)| source.end <= range.start);
        for (source, style) in &self.spans[first..] {
            if source.start >= range.end {
                break;
            }
            append_styled_text(
                out,
                &self.text[source.start.max(range.start)..source.end.min(range.end)],
                style,
            );
        }
    }
}

/// The surface painter uses a replacement cell for a standalone zero-width
/// cluster. Layout must reserve that same cell before placing a rail or wrap.
fn display_cells(grapheme: &str) -> usize {
    grapheme.width().max(1)
}

/// Width of the widest physical line, using the same grapheme widths as
/// wrapping and clipping. LF is structural, never a printable cell.
fn inline_width(spans: &[TextSpan]) -> usize {
    DisplayText::new(spans)
        .text
        .split('\n')
        .map(|line| line.graphemes(true).map(display_cells).sum())
        .max()
        .unwrap_or(0)
}

/// Clip a single table-cell line at a grapheme boundary. An overflowing
/// grapheme ends the prefix; later narrow spans must not skip ahead of it.
fn clip_spans(spans: &[TextSpan], width: usize) -> Vec<TextSpan> {
    let display = DisplayText::new(spans);
    let mut out = Vec::new();
    let mut used = 0;
    if width == 0 {
        return out;
    }
    for (offset, grapheme) in display.text.grapheme_indices(true) {
        if grapheme == "\n" {
            break;
        }
        let cells = display_cells(grapheme);
        if cells > width.saturating_sub(used) {
            break;
        }
        if grapheme.width() == 0 {
            append_styled_text(&mut out, "\u{fffd}", display.style_at(offset));
        } else {
            display.append_range(&mut out, offset..offset + grapheme.len());
        }
        used += cells;
    }
    out
}

/// Clip plain text at a grapheme boundary to at most `width` cells.  Used for
/// box labels and overflow markers, which must never split a cluster.
fn clip_grapheme_text(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true).take_while(|g| *g != "\n") {
        let cells = display_cells(grapheme);
        if cells > width.saturating_sub(used) {
            break;
        }
        out.push_str(if grapheme.width() == 0 {
            "\u{fffd}"
        } else {
            grapheme
        });
        used += cells;
    }
    out
}

/// Wrap complete graphemes, keeping every style fragment of a cluster on the
/// same line. Tabs use four cells, LF keeps explicit (including trailing)
/// breaks, and a zero-cell viewport emits only empty structural lines.
/// A grapheme wider than the viewport is displayed as U+FFFD in its first
/// fragment's style rather than overflowing or emitting half a cluster.
pub fn wrap_spans(spans: &[TextSpan], max_width: usize) -> Vec<Vec<TextSpan>> {
    let display = DisplayText::new(spans);
    if max_width == 0 {
        return display.text.split('\n').map(|_| Vec::new()).collect();
    }

    // Copy complete runs of styled text once per row. Only a replacement
    // character can split a run within a visual line.
    let mut result = Vec::new();
    let mut base = 0;
    for line in display.text.split('\n') {
        let end = base + line.len();
        let mut start = base;
        let mut row = Vec::new();
        if line.is_ascii() {
            // Sanitization has removed control characters. Each remaining
            // ASCII byte on this physical line occupies exactly one cell.
            while end - start > max_width {
                display.append_range(&mut row, start..start + max_width);
                result.push(std::mem::take(&mut row));
                start += max_width;
            }
        } else {
            let mut used = 0;
            for (relative, cluster) in line.grapheme_indices(true) {
                let offset = base + relative;
                let width = cluster.width();
                let replace = width == 0 || width > max_width;
                let cells = if replace { 1 } else { width };
                let wrap = cells > max_width - used;
                if wrap || replace {
                    display.append_range(&mut row, start..offset);
                    start = offset;
                }
                if wrap {
                    result.push(std::mem::take(&mut row));
                    used = 0;
                }
                if replace {
                    append_styled_text(&mut row, "\u{fffd}", display.style_at(offset));
                    start += cluster.len();
                }
                used += cells;
            }
        }
        display.append_range(&mut row, start..end);
        result.push(row);
        base = end + 1;
    }
    result
}

fn append_styled_text(line: &mut Vec<TextSpan>, text: &str, style: &TextSpan) {
    push_span(
        line,
        text.to_string(),
        style.bold,
        style.italic,
        style.code,
        style.strike,
        style.link.clone(),
    );
}

pub fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let spans = parse_inline(text);
    wrap_spans(&spans, max_width)
        .into_iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect())
        .collect()
}

fn wrap_plain_text(text: &str, max_width: usize) -> Vec<String> {
    let text = sanitize_text(text);
    let spans = vec![TextSpan {
        text,
        bold: false,
        italic: false,
        code: true,
        strike: false,
        link: None,
    }];
    wrap_spans(&spans, max_width)
        .into_iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        clip_spans, empty_span, inline_width, parse_inline, parse_markdown, parse_markdown_stream,
        render_markdown_block, render_markdown_block_with_glyph, sanitize_text, wrap_spans,
        wrap_text, MarkdownBlock, TextSpan,
    };
    use crate::capability::GlyphTier;
    use crate::state::RenderLine;
    use crate::theme::Theme;
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    fn plain_span(text: &str) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            ..empty_span()
        }
    }

    fn line_text(spans: &[TextSpan]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn parse_inline_preserves_emphasis_attributes() {
        let spans = parse_inline("plain **bold** *italic* ***both***");

        let bold = spans.iter().find(|span| span.text == "bold").unwrap();
        assert!(bold.bold);
        assert!(!bold.italic);

        let italic = spans.iter().find(|span| span.text == "italic").unwrap();
        assert!(!italic.bold);
        assert!(italic.italic);

        let both = spans.iter().find(|span| span.text == "both").unwrap();
        assert!(both.bold);
        assert!(both.italic);
    }

    #[test]
    fn parse_inline_keeps_unclosed_markers_as_plain_text() {
        let spans = parse_inline("literal *asterisk");

        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "literal *asterisk");
        assert!(!spans[0].bold);
        assert!(!spans[0].italic);
    }

    #[test]
    fn inline_links_leave_the_next_character_and_adjacent_styles_intact() {
        for tail in ["!", "é", "🎨", "世界", "\nnext", ""] {
            let spans = parse_inline(&format!("![alt](a b){tail}"));
            assert_eq!(spans[0].link.as_deref(), Some("ab"));
            assert_eq!(line_text(&spans), format!("alt{tail}"));
        }
        let spans = parse_inline("[one](1)[two](2)**end**");
        assert_eq!(line_text(&spans), "onetwoend");
        assert_eq!(spans[1].link.as_deref(), Some("2"));
        assert!(spans[2].bold);
    }

    #[test]
    fn inline_links_keep_label_and_safe_metadata() {
        let spans = parse_inline("[docs](https://example.test/a_(b)) and ![image](x)");
        let docs = spans.iter().find(|span| span.text == "docs").unwrap();
        assert_eq!(docs.link.as_deref(), Some("https://example.test/a_(b"));
        let image = spans.iter().find(|span| span.text == "image").unwrap();
        assert_eq!(image.link.as_deref(), Some("x"));
        assert!(!spans.iter().any(|span| span.text.contains("javascript:")));
    }

    #[test]
    fn parser_preserves_paragraph_newlines_and_supports_lists() {
        let blocks = parse_markdown("first\nsecond\n\n1. one\n  - nested\n\nlast");
        assert!(matches!(blocks[0], MarkdownBlock::Paragraph(_)));
        let MarkdownBlock::Paragraph(spans) = &blocks[0] else {
            unreachable!()
        };
        assert_eq!(spans[0].text, "first\nsecond");
        assert!(matches!(blocks[2], MarkdownBlock::OrderedListItem(1, _)));
        assert!(matches!(
            blocks[3],
            MarkdownBlock::NestedListItem { depth: 1, .. }
        ));
    }

    #[test]
    fn parser_supports_language_fences_and_incomplete_fences() {
        let blocks = parse_markdown("```rust extra\nlet x = 1;\n```");
        assert!(
            matches!(&blocks[0], MarkdownBlock::CodeBlock(Some(lang), code) if lang == "rust" && code == "let x = 1;")
        );
        let stream = parse_markdown_stream("answer\n```rust\nlet x", false);
        assert_eq!(stream.open_source, "```rust\nlet x");
        assert!(matches!(
            stream.committed.first(),
            Some(MarkdownBlock::Paragraph(_))
        ));
        let finalised = parse_markdown_stream("```rust\nlet x", true);
        assert!(
            matches!(finalised.committed.first(), Some(MarkdownBlock::CodeBlock(Some(lang), code)) if lang == "rust" && code == "let x")
        );
    }

    #[test]
    fn streaming_fence_commits_only_after_a_matching_complete_close() {
        for (opening, closing) in [("```rust", "```"), ("~~~~python", "~~~~")] {
            let source = format!("before\n{opening}\n界👩🏽‍💻\n{closing}");
            let stream = parse_markdown_stream(&source, false);
            assert!(stream.open_source.is_empty(), "{source:?}");
            assert!(
                matches!(&stream.committed[..], [MarkdownBlock::Paragraph(_), MarkdownBlock::CodeBlock(_, code)] if code == "界👩🏽‍💻"),
                "{stream:?}"
            );

            for malformed in ["~~", "``` suffix", "    ```"] {
                let source = format!("before\n{opening}\n界👩🏽‍💻\n{malformed}");
                let stream = parse_markdown_stream(&source, false);
                assert_eq!(stream.open_source, format!("{opening}\n界👩🏽‍💻\n{malformed}"));
            }
        }
    }

    #[test]
    fn narrow_list_and_quote_rows_never_exceed_viewport() {
        let blocks = parse_markdown("12345678901234567890. 界👩🏽‍💻tail\n                                        - nested\n> 界👩🏽‍💻tail");
        for width in 0..=12 {
            for block in &blocks {
                for glyph in [GlyphTier::Ascii, GlyphTier::UnicodeSafe] {
                    let lines = render_block_at(block, width, glyph);
                    assert!(
                        lines.iter().all(|line| rendered_line_width(line) <= width),
                        "width {width}, {block:?}, {glyph:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn long_cjk_emoji_code_rows_keep_rails_in_ascii_mode() {
        let source = "界👩🏽‍💻".repeat(250);
        let block = MarkdownBlock::CodeBlock(Some("界👩🏽‍💻".into()), source);
        for width in [2, 3, 6, 17, 80] {
            let rows = render_block_at(&block, width, GlyphTier::Ascii);
            assert!(
                rows.iter().all(|row| rendered_line_width(row) == width),
                "width {width}"
            );
            assert!(rows.iter().all(|row| {
                let text = rendered_text(row);
                text.starts_with(['+', '|']) && text.ends_with(['+', '|'])
            }));
            assert!(rendered_text(&rows[0]).starts_with('+'));
        }
    }

    #[test]
    fn parser_supports_gfm_tables_and_blank_lines() {
        let blocks = parse_markdown("| Name | Value |\n| :--- | ---: |\n| α | 2 |\n\nnext");
        let MarkdownBlock::Table { headers, rows } = &blocks[0] else {
            panic!("expected table: {blocks:?}")
        };
        assert_eq!(headers[0][0].text, "Name");
        assert_eq!(rows[0][0][0].text, "α");
        assert!(matches!(blocks[1], MarkdownBlock::BlankLine));
        assert!(matches!(blocks[2], MarkdownBlock::Paragraph(_)));
    }

    #[test]
    fn wrapping_borrows_clean_text_and_preserves_exact_width_rows() {
        let clean = [plain_span("abcd\nété!")];
        let display = super::DisplayText::new(&clean);
        assert!(matches!(display.text, std::borrow::Cow::Borrowed(_)));
        let raw = [plain_span("A\r\nB\u{1b}C")];
        assert_eq!(super::DisplayText::new(&raw).text, "A\nB\u{fffd}C");
        assert_eq!(wrap_text("abcd\nété!", 4), ["abcd", "été!"]);

        let rows = wrap_spans(&parse_inline("ab**cd**ef"), 3);
        assert_eq!(rows.len(), 2);
        assert_eq!(line_text(&rows[0]), "abc");
        assert_eq!(line_text(&rows[1]), "def");
        assert!(!rows[0][0].bold && rows[0][1].bold);
        assert!(rows[1][0].bold && !rows[1][1].bold);
    }

    #[test]
    fn wrapping_measures_complete_unicode_graphemes() {
        for (cluster, cells) in [("e\u{301}", 1), ("👨‍👩‍👧‍👦", 2), ("👍🏽", 2), ("❤️", 2), ("界", 2)]
        {
            let source = format!("a{cluster}b");
            let spans = vec![plain_span(&source)];
            assert_eq!(inline_width(&spans), cells + 2);
            for width in [0, 1, 2, 18, 80] {
                let lines = wrap_spans(&spans, width);
                let text: Vec<_> = lines.iter().map(|line| line_text(line)).collect();
                assert!(text.iter().all(|line| line.width() <= width));
                let expected = if width == 0 {
                    String::new()
                } else if cells > width {
                    "a\u{fffd}b".to_string()
                } else {
                    source.clone()
                };
                assert_eq!(
                    text.concat(),
                    expected,
                    "cluster {cluster:?}, width {width}"
                );
                if width >= cells {
                    assert!(text.iter().any(|line| line.contains(cluster)));
                }
            }
        }
        assert_eq!(wrap_text("e\u{301}e\u{301}", 1), ["e\u{301}", "e\u{301}"]);
        assert_eq!(wrap_text("a👩🏽‍💻b", 2), ["a", "👩🏽‍💻", "b"]);
    }

    #[test]
    fn long_unbreakable_tokens_are_bounded_without_losing_clusters() {
        let source = "e\u{301}👩🏽‍💻界abc".repeat(257);
        let spans = vec![plain_span(&source)];
        for width in [0, 1, 2, 18, 80] {
            let lines = wrap_spans(&spans, width);
            let text: Vec<_> = lines.iter().map(|line| line_text(line)).collect();
            assert!(text.iter().all(|line| line.width() <= width));
            let expected: Vec<_> = if width == 0 {
                Vec::new()
            } else {
                source
                    .graphemes(true)
                    .map(|cluster| {
                        if cluster.width() > width {
                            "\u{fffd}"
                        } else {
                            cluster
                        }
                    })
                    .collect()
            };
            let actual: Vec<_> = text.iter().flat_map(|line| line.graphemes(true)).collect();
            assert_eq!(actual, expected, "width {width}");
            assert_eq!(spans[0].text, source);
        }
    }

    #[test]
    fn graphemes_crossing_style_boundaries_keep_all_fragments_and_metadata() {
        for cluster in ["e\u{301}", "👨‍👩‍👧‍👦", "👍🏽", "❤️"] {
            let mut spans = vec![plain_span("x")];
            spans.extend(cluster.chars().enumerate().map(|(index, ch)| TextSpan {
                text: ch.to_string(),
                bold: index % 2 == 0,
                italic: index % 2 != 0,
                code: index % 3 == 0,
                strike: index % 3 != 0,
                link: Some(format!("https://example.test/{index}")),
            }));
            spans.push(plain_span("y"));
            let original = spans.clone();
            let width = cluster.width();
            let lines = wrap_spans(&spans, width);
            let line = lines
                .iter()
                .find(|line| line_text(line) == cluster)
                .unwrap();
            assert_eq!(*line, spans[1..spans.len() - 1]);
            assert_eq!(inline_width(line), width);
            assert_eq!(spans, original);
            let clipped = clip_spans(&spans[1..], width);
            assert_eq!(clipped, spans[1..spans.len() - 1]);
        }

        let source = "**e**\u{301}";
        let spans = parse_inline(source);
        let original = spans.clone();
        assert_eq!(wrap_spans(&spans, 1), vec![original.clone()]);
        assert_eq!(clip_spans(&spans, 1), original);
        assert_eq!(spans, original);
        assert_eq!(source, "**e**\u{301}");
    }

    #[test]
    fn clipping_keeps_whole_prefix_graphemes_and_stops_at_overflow() {
        let source = "e\u{301}👩🏽‍💻❤️界end";
        let spans = vec![plain_span(source)];
        for width in [0, 1, 2, 18, 80] {
            let mut used = 0;
            let expected: String = source
                .graphemes(true)
                .take_while(|cluster| {
                    used += cluster.width();
                    width > 0 && used <= width
                })
                .collect();
            let clipped = clip_spans(&spans, width);
            assert_eq!(line_text(&clipped), expected, "width {width}");
            assert!(inline_width(&clipped) <= width);
        }
        assert!(clip_spans(&[plain_span("界"), plain_span("later")], 1).is_empty());
        assert_eq!(line_text(&clip_spans(&[plain_span("a\nb")], 80)), "a");
        assert_eq!(inline_width(&[plain_span("a\n界")]), 2);
    }

    #[test]
    fn wrapping_preserves_explicit_newlines_including_empty_final_lines() {
        let source = "e\u{301}\n\n👩🏽‍💻\n";
        for width in [0, 1, 2, 18, 80] {
            let actual: Vec<_> = wrap_spans(&[plain_span(source)], width)
                .iter()
                .map(|line| line_text(line))
                .collect();
            let expected = match width {
                0 => vec!["", "", "", ""],
                1 => vec!["e\u{301}", "", "\u{fffd}", ""],
                _ => vec!["e\u{301}", "", "👩🏽‍💻", ""],
            };
            assert_eq!(actual, expected);
        }
        assert_eq!(wrap_text("\n", 1), ["", ""]);
        assert_eq!(wrap_text("", 0), [""]);
        assert_eq!(wrap_text("", 1), [""]);
    }

    #[test]
    fn normalization_borrows_unicode_and_keeps_split_line_breaks() {
        let clean = "Écran 🦔\n次";
        assert!(matches!(
            super::normalized_text(clean),
            std::borrow::Cow::Borrowed(s) if s == clean
        ));
        // A tab or CR in the same span could mask a missed C1 control.
        assert_eq!(super::normalized_text("a\u{9b}b"), "a\u{fffd}b");
        let spans = [
            plain_span("x\r"),
            plain_span(""),
            TextSpan {
                bold: true,
                ..plain_span("\né\r")
            },
            plain_span("\n"),
            plain_span("\n[\u{9b}\t]"),
        ];
        let display = super::DisplayText::new(&spans);
        assert_eq!(display.text, "x\né\n\n[\u{fffd}    ]");
        assert!(display.style_at(2).bold);
        assert!(!display.style_at(5).bold);
        let link = parse_inline("[a\u{1b}b](url)");
        assert_eq!(line_text(&link), "a\u{fffd}b");
    }

    #[test]
    fn layout_sanitizes_raw_spans_with_fixed_tabs_without_mutating_source() {
        let spans = vec![
            plain_span("a\t\u{1b}[31m\0\u{7f}\u{85}\r"),
            TextSpan {
                bold: true,
                ..plain_span("\nb\rc")
            },
        ];
        let original = spans.clone();
        let raw = line_text(&spans);
        let safe = sanitize_text(&raw);
        assert_eq!(safe, "a    \u{fffd}[31m\u{fffd}\u{fffd}\u{fffd}\nb\nc");
        for width in [0, 1, 2, 18, 80] {
            let wrapped = wrap_spans(&spans, width);
            let text: Vec<_> = wrapped.iter().map(|line| line_text(line)).collect();
            assert!(text.iter().all(|line| line.width() <= width));
            assert!(text.iter().all(|line| !line.chars().any(char::is_control)));
            if width > 0 {
                assert_eq!(text.concat(), safe.replace('\n', ""));
            }
        }
        assert_eq!(inline_width(&[plain_span("a\tb")]), 6);
        assert_eq!(line_text(&clip_spans(&[plain_span("a\tb")], 5)), "a    ");
        assert_eq!(spans, original);
    }

    #[test]
    fn terminal_controls_are_replaced_and_rendering_is_bounded() {
        let blocks = parse_markdown("text\u{1b}[31m\tvalue");
        let MarkdownBlock::Paragraph(spans) = &blocks[0] else {
            panic!("expected paragraph")
        };
        assert!(spans.iter().any(|span| span.text.contains('\u{fffd}')));
        assert!(!spans.iter().any(|span| span.text.contains('\t')));
        let mut lines = Vec::new();
        render_markdown_block(&blocks[0], 8, &Theme::load(), false, &mut lines);
        assert!(!lines.is_empty());
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.text.chars().count())
                .sum::<usize>()
                <= 8
        }));
    }

    /// Display width of one rendered row, using the same grapheme measure as
    /// wrapping and clipping.
    fn rendered_line_width(line: &RenderLine) -> usize {
        line.spans
            .iter()
            .map(|span| {
                span.text
                    .graphemes(true)
                    .map(UnicodeWidthStr::width)
                    .sum::<usize>()
            })
            .sum()
    }

    fn rendered_text(line: &RenderLine) -> String {
        line.spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<Vec<_>>()
            .concat()
    }

    fn render_block_at(block: &MarkdownBlock, width: usize, glyph: GlyphTier) -> Vec<RenderLine> {
        let mut lines = Vec::new();
        render_markdown_block_with_glyph(block, width, &Theme::load(), false, &mut lines, glyph);
        lines
    }

    #[test]
    fn code_block_draws_a_complete_bounded_box_at_standard_widths() {
        let block =
            MarkdownBlock::CodeBlock(Some("rust".into()), "let x = 1;\n\nfn main() {}".into());
        for width in [40usize, 80, 100] {
            let lines = render_block_at(&block, width, GlyphTier::UnicodeSafe);
            assert!(lines.len() >= 3, "width {width}");
            let first = rendered_text(&lines[0]);
            let last = rendered_text(&lines[lines.len() - 1]);
            assert_eq!(
                rendered_line_width(&lines[0]),
                width,
                "top rule at width {width}: {first:?}"
            );
            assert!(
                first.starts_with('┌') && first.ends_with('┐'),
                "width {width}: {first:?}"
            );
            assert!(first.contains("rust"), "width {width}: {first:?}");
            assert_eq!(rendered_line_width(&lines[lines.len() - 1]), width);
            assert!(
                last.starts_with('└') && last.ends_with('┘'),
                "width {width}: {last:?}"
            );
            for line in &lines[1..lines.len() - 1] {
                let text = rendered_text(line);
                assert!(
                    text.starts_with('│') && text.ends_with('│'),
                    "width {width}: {text:?}"
                );
            }
            for line in &lines {
                assert!(
                    rendered_line_width(line) <= width,
                    "width {width}: {:?} exceeds the measure",
                    rendered_text(line)
                );
            }
            assert!(lines
                .iter()
                .any(|l| rendered_text(l).contains("let x = 1;")));
            assert!(lines
                .iter()
                .any(|l| rendered_text(l).contains("fn main() {}")));
        }
    }

    #[test]
    fn code_block_ascii_tier_stays_consistent_and_bounded() {
        let block = MarkdownBlock::CodeBlock(Some("py".into()), "x = 1".into());
        for width in [10usize, 40, 80] {
            let lines = render_block_at(&block, width, GlyphTier::Ascii);
            let first = rendered_text(&lines[0]);
            let last = rendered_text(&lines[lines.len() - 1]);
            assert!(
                first.starts_with('+') && first.ends_with('+'),
                "width {width}: {first:?}"
            );
            assert!(first.contains("py"), "width {width}: {first:?}");
            assert!(
                last.starts_with('+') && last.ends_with('+'),
                "width {width}: {last:?}"
            );
            let body = rendered_text(&lines[1]);
            assert!(
                body.starts_with('|') && body.ends_with('|'),
                "width {width}: {body:?}"
            );
            assert!(body.contains("x = 1"), "width {width}: {body:?}");
            for line in &lines {
                let text = rendered_text(line);
                assert!(
                    rendered_line_width(line) <= width,
                    "width {width}: {text:?} exceeds the measure"
                );
                assert!(
                    !text.contains('─') && !text.contains('┌') && !text.contains('│'),
                    "width {width}: unicode glyph in ascii tier: {text:?}"
                );
            }
        }
    }

    #[test]
    fn code_block_box_degrades_cell_safely_at_narrow_widths() {
        let block = MarkdownBlock::CodeBlock(Some("rust".into()), "x".repeat(50));
        for width in 1usize..=12 {
            let lines = render_block_at(&block, width, GlyphTier::UnicodeSafe);
            assert!(!lines.is_empty(), "width {width}");
            let first = rendered_text(&lines[0]);
            let last = rendered_text(&lines[lines.len() - 1]);
            if width == 1 {
                // A one-cell viewport holds corners only; no row overflows.
                assert_eq!(first, "┌", "width {width}");
                assert_eq!(last, "└", "width {width}");
            } else {
                assert!(
                    first.starts_with('┌') && first.ends_with('┐'),
                    "width {width}: {first:?}"
                );
                assert!(
                    last.starts_with('└') && last.ends_with('┘'),
                    "width {width}: {last:?}"
                );
                for line in &lines[1..lines.len() - 1] {
                    let text = rendered_text(line);
                    assert!(
                        text.starts_with('│') && text.ends_with('│'),
                        "width {width}: {text:?}"
                    );
                }
            }
            for line in &lines {
                assert!(
                    rendered_line_width(line) <= width,
                    "width {width}: {:?} exceeds the measure",
                    rendered_text(line)
                );
            }
        }
    }

    #[test]
    fn wide_table_shrinks_proportionally_within_the_measure() {
        let body = ["aaaaaaaaaa"; 10].join(" | ");
        let sep = ["---"; 10].join(" | ");
        let source = format!("| {body} |\n| {sep} |\n| {body} |");
        let blocks = parse_markdown(&source);
        let MarkdownBlock::Table { .. } = &blocks[0] else {
            panic!("expected table: {blocks:?}")
        };
        // Ten 10-cell columns need 131 cells; 80 must shrink them, not clip.
        let lines = render_block_at(&blocks[0], 80, GlyphTier::UnicodeSafe);
        assert_eq!(lines.len(), 5, "borders, header and one row");
        let widths: Vec<usize> = lines.iter().map(rendered_line_width).collect();
        for (index, line_width) in widths.iter().enumerate() {
            assert!(
                *line_width <= 80,
                "line {index} is {:?}, over the measure",
                rendered_text(&lines[index])
            );
        }
        // Borders and rows form one consistent box: every line has the same
        // shrunk width, with corners and rails in place.
        assert!(
            widths.iter().all(|w| *w == widths[0]),
            "inconsistent box widths: {widths:?}"
        );
        let top = rendered_text(&lines[0]);
        assert!(top.starts_with('┌') && top.ends_with('┐'), "{top:?}");
        assert!(top.contains('┬'), "{top:?}");
        let header = rendered_text(&lines[1]);
        assert!(
            header.starts_with('│') && header.ends_with('│'),
            "{header:?}"
        );
        let mid = rendered_text(&lines[2]);
        assert!(mid.starts_with('├') && mid.ends_with('┤'), "{mid:?}");
    }

    #[test]
    fn table_too_narrow_for_all_columns_marks_hidden_ones() {
        let source = "| a | b | cccc | dddd |\n| --- | --- | --- | --- |\n| 1 | 2 | 3333 | 4444 |";
        let blocks = parse_markdown(source);
        let MarkdownBlock::Table { .. } = &blocks[0] else {
            panic!("expected table: {blocks:?}")
        };
        // Four columns need 17 cells; 16 shows three and marks the fourth.
        let lines = render_block_at(&blocks[0], 16, GlyphTier::UnicodeSafe);
        assert!(!lines.is_empty());
        for line in &lines {
            assert!(
                rendered_line_width(line) <= 16,
                "{:?} exceeds the measure",
                rendered_text(line)
            );
        }
        let header = rendered_text(&lines[1]);
        assert!(header.contains("…+1"), "{header:?}");
        assert!(!header.contains("dddd"), "{header:?}");
        let top = rendered_text(&lines[0]);
        assert!(top.starts_with('┌') && top.ends_with('┐'), "{top:?}");
    }

    #[test]
    fn table_ascii_tier_stays_bounded_and_consistent() {
        let source = "| a | b | cccc | dddd |\n| --- | --- | --- | --- |\n| 1 | 2 | 3333 | 4444 |";
        let blocks = parse_markdown(source);
        let lines = render_block_at(&blocks[0], 16, GlyphTier::Ascii);
        for line in &lines {
            let text = rendered_text(line);
            assert!(
                rendered_line_width(line) <= 16,
                "{text:?} exceeds the measure"
            );
            assert!(
                !text.contains('│') && !text.contains('┌') && !text.contains('─'),
                "unicode glyph in ascii tier: {text:?}"
            );
        }
        let header = rendered_text(&lines[1]);
        assert!(
            header.starts_with('|') && header.ends_with('|'),
            "{header:?}"
        );
        assert!(header.contains('.'), "{header:?}");
        assert!(!header.contains("dddd"), "{header:?}");
        let top = rendered_text(&lines[0]);
        assert!(top.starts_with('+') && top.ends_with('+'), "{top:?}");
    }

    #[test]
    fn table_narrower_than_one_column_emits_a_bounded_marker() {
        let source = "| aa | bb |\n| --- | --- |\n| 1 | 2 |";
        let blocks = parse_markdown(source);
        let MarkdownBlock::Table { .. } = &blocks[0] else {
            panic!("expected table: {blocks:?}")
        };
        // Not even one column fits: one explicit truncation marker line.
        let lines = render_block_at(&blocks[0], 3, GlyphTier::UnicodeSafe);
        assert_eq!(lines.len(), 1);
        let text = rendered_text(&lines[0]);
        assert!(rendered_line_width(&lines[0]) <= 3, "{text:?}");
        assert!(text.contains('…'), "{text:?}");

        // A zero-cell viewport emits nothing rather than an overflowing row.
        let empty = render_block_at(&blocks[0], 0, GlyphTier::UnicodeSafe);
        assert!(empty.is_empty());
    }

    #[test]
    fn single_column_table_fits_the_narrowest_measure() {
        let source = "| hi |\n| --- |\n| yo |";
        let blocks = parse_markdown(source);
        let MarkdownBlock::Table { .. } = &blocks[0] else {
            panic!("expected table: {blocks:?}")
        };
        let lines = render_block_at(&blocks[0], 5, GlyphTier::UnicodeSafe);
        assert_eq!(lines.len(), 5);
        for line in &lines {
            let text = rendered_text(line);
            assert_eq!(rendered_line_width(line), 5, "{text:?}");
        }
        let top = rendered_text(&lines[0]);
        assert!(top.starts_with('┌') && top.ends_with('┐'), "{top:?}");
    }
}

//! Render selectable Markdown with safe clickable HTTP(S) links and highlighted code.
use super::{copy, elide, label, rail, shape, tr, ty, Ink, Theme};
use egui::{
    cache::{ComputerMut, FrameCache},
    pos2,
    text::LayoutJob,
    vec2, Align, Color32, CursorIcon, FontId, Frame, Galley, Layout, Margin, OpenUrl, Pos2, Rect,
    RichText, ScrollArea, Shape, Stroke, TextFormat, Ui,
};
use pulldown_cmark::Alignment;
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
};

mod parse;
#[cfg(test)]
mod tests;

struct Block {
    depth: usize,
    quotes: usize,
    body: Body,
}

#[derive(Clone)]
struct LinkSpan {
    chars: Range<usize>,
    url: String,
}

struct Cell {
    job: LayoutJob,
    links: Vec<LinkSpan>,
}

enum Body {
    Text {
        job: LayoutJob,
        links: Vec<LinkSpan>,
        heading: bool,
    },
    Code {
        language: String,
        source: String,
    },
    Rule,
    Table(Table),
}

#[derive(Default)]
struct Table {
    columns: Vec<Alignment>,
    rows: Vec<Vec<Cell>>,
}

#[derive(Clone, Copy, Hash)]
struct Palette {
    text: Color32,
    primary: Color32,
    muted: Color32,
    container: Color32,
}

impl From<Theme> for Palette {
    fn from(t: Theme) -> Self {
        Self {
            text: t.text,
            primary: t.primary,
            muted: t.muted,
            container: t.raised,
        }
    }
}

#[derive(Default)]
struct Markdown;

impl ComputerMut<(&str, Palette), Arc<Vec<Block>>> for Markdown {
    fn compute(&mut self, (text, palette): (&str, Palette)) -> Arc<Vec<Block>> {
        Arc::new(parse::parse(text, palette))
    }
}

pub(super) fn answer(ui: &mut Ui, t: Theme, text: &str) {
    render(ui, t, text, None);
}

pub(super) fn live_answer(ui: &mut Ui, t: Theme, text: &str, ink: &Ink) {
    render(ui, t, text, Some(ink));
}

fn link_rects(galley: &Galley, origin: Pos2, chars: &Range<usize>) -> Vec<Rect> {
    let mut rects = Vec::new();
    let mut row_start = 0usize;
    for row in &galley.rows {
        let row_len = row.char_count_excluding_newline();
        let overlap_start = chars.start.max(row_start);
        let overlap_end = chars.end.min(row_start + row_len);
        if overlap_start < overlap_end {
            let x0 = origin.x + row.pos.x + row.x_offset(overlap_start - row_start);
            let x1 = origin.x + row.pos.x + row.x_offset(overlap_end - row_start);
            let y0 = origin.y + row.min_y();
            let y1 = origin.y + row.max_y();
            if x1 > x0 && y1 > y0 {
                rects.push(Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)));
            }
        }
        row_start += row.char_count_including_newline();
    }
    rects
}

fn find_text_shape(shape: &Shape) -> Option<(Arc<Galley>, Pos2)> {
    match shape {
        Shape::Text(txt) => Some((txt.galley.clone(), txt.pos)),
        Shape::Vec(items) => items.iter().rev().find_map(find_text_shape),
        _ => None,
    }
}

fn text_label(ui: &mut Ui, t: Theme, mut job: LayoutJob, links: &[LinkSpan], ink: Option<&Ink>) {
    if let Some(ink) = ink {
        ink.tint(&mut job, ui.input(|i| i.time), t.primary);
    }
    if links.is_empty() {
        label(ui, job);
        return;
    }
    let layer = ui.layer_id();
    let before = ui
        .ctx()
        .graphics(|g| g.get(layer).map_or(0, |l| l.all_entries().count()));
    let response = label(ui, job);
    crate::design::motion::watch_continuous_hover_rect(ui, response.rect);
    if !(response.hovered() || response.clicked()) {
        return;
    }
    let pointer = ui.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()));
    let Some(pos) = pointer.filter(|pos| ui.clip_rect().contains(*pos)) else {
        return;
    };
    let placed = ui.ctx().graphics(|g| {
        g.get(layer).and_then(|l| {
            l.all_entries()
                .skip(before)
                .filter_map(|entry| find_text_shape(&entry.shape))
                .last()
        })
    });
    let Some((galley, origin)) = placed else {
        return;
    };
    let hit = links.iter().find_map(|link| {
        let rects = link_rects(&galley, origin, &link.chars);
        rects
            .iter()
            .any(|r| r.contains(pos))
            .then_some((link, rects))
    });
    if let Some((link, rects)) = hit {
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let painter = ui.painter();
            let underline = Stroke::new(1.0_f32, t.primary.gamma_multiply(0.85));
            for r in &rects {
                let y = (r.bottom() - 2.0).max(r.top());
                painter.line_segment([pos2(r.left(), y), pos2(r.right(), y)], underline);
            }
            response.clone().on_hover_text_at_pointer(&link.url);
        }
        if response.clicked() {
            ui.ctx().open_url(OpenUrl::new_tab(&link.url));
        }
    }
}

pub(crate) fn markdown(ui: &mut Ui, t: Theme, text: &str) {
    render(ui, t, text, None);
}

fn render(ui: &mut Ui, t: Theme, text: &str, ink: Option<&Ink>) {
    // Only the streaming message or a palette change needs a fresh parse.
    type Answers = FrameCache<Arc<Vec<Block>>, Markdown>;
    let blocks = ui.memory_mut(|m| m.caches.cache::<Answers>().get((text, Palette::from(t))));
    for (i, block) in blocks.iter().enumerate() {
        let ink = ink.filter(|_| i + 1 == blocks.len());
        let inset = (block.depth.min(4) * 18 + block.quotes.min(3) * 16)
            .min((ui.available_width() - 168.).max(0.) as usize);
        if i > 0 {
            let gap = if matches!(block.body, Body::Text { heading: true, .. }) {
                12.
            } else {
                5.
            };
            ui.add_space(gap);
        }
        let rect = Frame::new()
            .inner_margin(Margin {
                left: inset as i8,
                ..Default::default()
            })
            .show(ui, |ui| {
                ui.push_id(i, |ui| match &block.body {
                    Body::Text { job, links, .. } => {
                        text_label(ui, t, job.clone(), links, ink);
                    }
                    Body::Code { language, source } => code(ui, t, language, source, ink),
                    Body::Rule => {
                        ui.separator();
                    }
                    Body::Table(table) => table.show(ui, t),
                });
            })
            .response
            .rect;
        // The working indicator can be clipped while the last visible
        // text is still settling. Own the wake until Ink clears the tint.
        if ink.is_some_and(Ink::active)
            && matches!(block.body, Body::Text { .. } | Body::Code { .. })
            && ui.is_rect_visible(rect)
        {
            crate::design::motion::request_repaint_if_visible(ui.ctx(), None);
        }
        if block.quotes > 0 && inset > 6 {
            let x = rect.left() + inset as f32 - 10.;
            rail(ui, rect, x, t.secondary);
        }
    }
}

impl Table {
    fn show(&self, ui: &mut Ui, t: Theme) {
        let count = self.columns.len().max(1);
        let width = ui.available_width();
        // Widths depend on the viewport, never the active row or hover state.
        let column = (width / count as f32).max(122.);
        let total = count as f32 * column;
        ScrollArea::horizontal()
            .id_salt("table")
            .min_scrolled_width(1.)
            .max_width(width)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(total);
                ui.spacing_mut().item_spacing = vec2(0., shape::GAP);
                for (i, row) in self.rows.iter().enumerate() {
                    let fill = if i == 0 {
                        t.raised
                    } else if i % 2 == 1 {
                        t.base
                    } else {
                        t.container
                    };
                    Frame::new()
                        .fill(fill)
                        .corner_radius(shape::list(i == 0, i + 1 == self.rows.len(), 0., 0.))
                        .show(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                for (cell_item, align) in row.iter().zip(&self.columns) {
                                    let align = match align {
                                        Alignment::Center => Align::Center,
                                        Alignment::Right => Align::Max,
                                        _ => Align::Min,
                                    };
                                    ui.allocate_ui_with_layout(
                                        vec2(column, 0.),
                                        Layout::top_down(align),
                                        |ui| {
                                            ui.set_width(column);
                                            Frame::new()
                                                .inner_margin(Margin::symmetric(10, 7))
                                                .show(ui, |ui| {
                                                    ui.set_width(column - 20.);
                                                    if !cell_item.job.text.is_empty() {
                                                        let mut cell = cell_item.job.clone();
                                                        cell.halign = align;
                                                        text_label(
                                                            ui,
                                                            t,
                                                            cell,
                                                            &cell_item.links,
                                                            None,
                                                        );
                                                    } else {
                                                        ui.add_space(20.);
                                                    }
                                                });
                                        },
                                    );
                                }
                            });
                        });
                }
                if total > width {
                    ui.add_space(8.);
                }
            });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LangKind {
    Rust,
    Python,
    JsTs,
    Shell,
    PowerShell,
    Json,
    Sql,
    Other,
}

impl LangKind {
    fn from_info(lang: &str) -> Self {
        match lang.trim().to_ascii_lowercase().as_str() {
            "rs" | "rust" => Self::Rust,
            "py" | "python" => Self::Python,
            "js" | "javascript" | "jsx" | "mjs" | "cjs" | "ts" | "typescript" | "tsx" => Self::JsTs,
            "sh" | "bash" | "zsh" | "shell" | "fish" => Self::Shell,
            "ps1" | "pwsh" | "powershell" => Self::PowerShell,
            "json" | "jsonc" => Self::Json,
            "sql" | "sqlite" | "postgres" | "postgresql" | "mysql" => Self::Sql,
            _ => Self::Other,
        }
    }

    fn uses_hash_comments(self) -> bool {
        matches!(
            self,
            Self::Python | Self::Shell | Self::PowerShell | Self::Other
        )
    }

    fn uses_slash_comments(self) -> bool {
        matches!(self, Self::Rust | Self::JsTs | Self::Json | Self::Other)
    }

    fn uses_dash_comments(self) -> bool {
        matches!(self, Self::Sql)
    }
}

const CODE_CACHE_CAPACITY: usize = 128;
const CODE_FONT_SIZE: f32 = 14.;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CodeThemeKey {
    text: Color32,
    primary: Color32,
    secondary: Color32,
    tertiary: Color32,
    muted: Color32,
}

impl From<Theme> for CodeThemeKey {
    fn from(t: Theme) -> Self {
        Self {
            text: t.text,
            primary: t.primary,
            secondary: t.secondary,
            tertiary: t.tertiary,
            muted: t.muted,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CodeCacheKey {
    code_hash: u64,
    lang_hash: u64,
    theme: CodeThemeKey,
    font_size_bits: u32,
}

#[derive(Clone)]
struct CachedHighlight {
    last_used: u64,
    lang: String,
    job: Arc<LayoutJob>,
}

#[derive(Clone, Default)]
struct HighlightCache {
    tick: u64,
    entries: HashMap<CodeCacheKey, CachedHighlight>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl HighlightCache {
    fn key(code: &str, lang: &str, t: Theme) -> CodeCacheKey {
        let hash_str = |s: &str| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            s.hash(&mut h);
            h.finish()
        };
        CodeCacheKey {
            code_hash: hash_str(code),
            lang_hash: hash_str(lang),
            theme: CodeThemeKey::from(t),
            font_size_bits: CODE_FONT_SIZE.to_bits(),
        }
    }

    fn get(&mut self, key: &CodeCacheKey, code: &str, lang: &str) -> Option<Arc<LayoutJob>> {
        let entry = self.entries.get_mut(key)?;
        if entry.lang != lang || entry.job.text != code {
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        entry.last_used = self.tick;
        #[cfg(test)]
        {
            self.hits += 1;
        }
        Some(Arc::clone(&entry.job))
    }

    fn insert(&mut self, key: CodeCacheKey, lang: &str, job: Arc<LayoutJob>) {
        if self.entries.len() >= CODE_CACHE_CAPACITY && !self.entries.contains_key(&key) {
            if let Some(evict) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| *k)
            {
                self.entries.remove(&evict);
            }
        }
        self.tick = self.tick.wrapping_add(1);
        #[cfg(test)]
        {
            self.misses += 1;
        }
        self.entries.insert(
            key,
            CachedHighlight {
                last_used: self.tick,
                lang: lang.to_owned(),
                job,
            },
        );
    }
}

fn cached_highlight(ui: &Ui, code: &str, lang: &str, t: Theme) -> Arc<LayoutJob> {
    let key = HighlightCache::key(code, lang, t);
    let cache_id = egui::Id::new("kepik.prose.highlight_cache");
    if let Some(job) = ui.data_mut(|d| {
        d.get_temp_mut_or_default::<HighlightCache>(cache_id)
            .get(&key, code, lang)
    }) {
        return job;
    }
    let job = Arc::new(highlight_code(code, lang, t));
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<HighlightCache>(cache_id)
            .insert(key, lang, Arc::clone(&job));
    });
    job
}

fn code_format(color: Color32) -> TextFormat {
    TextFormat {
        font_id: FontId::monospace(CODE_FONT_SIZE),
        line_height: Some(20.),
        color,
        ..Default::default()
    }
}

fn push_code_span(
    job: &mut LayoutJob,
    pending: &mut Option<(usize, usize, Color32)>,
    code: &str,
    start: usize,
    end: usize,
    color: Color32,
) {
    if start >= end {
        return;
    }
    match pending {
        Some((_, prev_end, prev_color)) if *prev_end == start && *prev_color == color => {
            *prev_end = end;
        }
        Some((prev_start, prev_end, prev_color)) => {
            job.append(&code[*prev_start..*prev_end], 0., code_format(*prev_color));
            *pending = Some((start, end, color));
        }
        None => *pending = Some((start, end, color)),
    }
}

fn scan_quoted(code: &str, start: usize, quote: u8, stop_at_newline: bool) -> usize {
    let bytes = code.as_bytes();
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if stop_at_newline && b == b'\n' {
            return i;
        }
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn is_rust_char_literal(code: &str, start: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let first = *bytes.get(start + 1)?;
    if first == b'\'' || first == b'\n' || first == b'\r' {
        return None;
    }
    if first == b'\\' {
        let mut i = start + 2;
        if i >= bytes.len() {
            return None;
        }
        i += 1;
        while i < bytes.len() && i < start + 14 {
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            if bytes[i] == b'\n' {
                return None;
            }
            i += 1;
        }
        None
    } else {
        let ch = code[start + 1..].chars().next()?;
        let close = start + 1 + ch.len_utf8();
        (bytes.get(close) == Some(&b'\'')).then_some(close + 1)
    }
}

fn is_json_key_suffix(code: &str, end: usize) -> bool {
    let bytes = code.as_bytes();
    let mut i = end;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    bytes.get(i) == Some(&b':')
}

fn is_boolean_or_nil(word: &str) -> bool {
    matches!(
        word,
        "true" | "false" | "True" | "False" | "None" | "null" | "undefined" | "nil"
    ) || word.eq_ignore_ascii_case("$true")
        || word.eq_ignore_ascii_case("$false")
        || word.eq_ignore_ascii_case("$null")
}

fn is_keyword(word: &str, kind: LangKind) -> bool {
    let lower;
    let check = if matches!(kind, LangKind::Sql | LangKind::PowerShell) {
        lower = word.to_ascii_lowercase();
        lower.as_str()
    } else {
        word
    };
    matches!(
        check,
        "fn" | "let"
            | "mut"
            | "const"
            | "static"
            | "pub"
            | "struct"
            | "enum"
            | "impl"
            | "trait"
            | "type"
            | "where"
            | "for"
            | "in"
            | "while"
            | "loop"
            | "if"
            | "else"
            | "elif"
            | "elseif"
            | "then"
            | "fi"
            | "do"
            | "done"
            | "until"
            | "case"
            | "esac"
            | "match"
            | "switch"
            | "default"
            | "return"
            | "break"
            | "continue"
            | "use"
            | "mod"
            | "crate"
            | "self"
            | "Self"
            | "super"
            | "async"
            | "await"
            | "move"
            | "ref"
            | "unsafe"
            | "extern"
            | "as"
            | "dyn"
            | "def"
            | "class"
            | "import"
            | "from"
            | "yield"
            | "with"
            | "try"
            | "except"
            | "catch"
            | "finally"
            | "raise"
            | "throw"
            | "pass"
            | "lambda"
            | "and"
            | "or"
            | "not"
            | "is"
            | "nonlocal"
            | "global"
            | "function"
            | "var"
            | "of"
            | "new"
            | "extends"
            | "export"
            | "typeof"
            | "instanceof"
            | "interface"
            | "implements"
            | "readonly"
            | "exit"
            | "local"
            | "unset"
            | "shift"
            | "source"
            | "param"
            | "foreach"
            | "filter"
            | "begin"
            | "process"
            | "end"
            | "select"
            | "join"
            | "inner"
            | "left"
            | "right"
            | "outer"
            | "on"
            | "insert"
            | "into"
            | "values"
            | "update"
            | "set"
            | "delete"
            | "create"
            | "alter"
            | "drop"
            | "table"
            | "index"
            | "view"
            | "group"
            | "by"
            | "order"
            | "having"
            | "limit"
            | "offset"
            | "union"
            | "all"
            | "distinct"
            | "when"
            | "exists"
            | "returning"
    )
}

pub(super) fn highlight_code(code: &str, lang: &str, t: Theme) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    if code.is_empty() {
        return job;
    }

    let kind = LangKind::from_info(lang);
    let bytes = code.as_bytes();
    let mut pending: Option<(usize, usize, Color32)> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        let rest = &code[i..];
        let b = bytes[i];

        if kind.uses_slash_comments() && rest.starts_with("/*") {
            let end = rest[2..].find("*/").map_or(bytes.len(), |p| i + 2 + p + 2);
            push_code_span(&mut job, &mut pending, code, i, end, t.muted);
            i = end;
            continue;
        }
        if kind == LangKind::PowerShell && rest.starts_with("<#") {
            let end = rest[2..].find("#>").map_or(bytes.len(), |p| i + 2 + p + 2);
            push_code_span(&mut job, &mut pending, code, i, end, t.muted);
            i = end;
            continue;
        }
        let slash_comment = kind.uses_slash_comments()
            && rest.starts_with("//")
            && (kind != LangKind::Other || i == 0 || bytes[i - 1] != b':');
        let hash_comment = kind.uses_hash_comments()
            && b == b'#'
            && (kind != LangKind::Other || i == 0 || bytes[i - 1].is_ascii_whitespace());
        let dash_comment = kind.uses_dash_comments() && rest.starts_with("--");
        if slash_comment || hash_comment || dash_comment {
            let end = rest.find('\n').map_or(bytes.len(), |p| i + p);
            push_code_span(&mut job, &mut pending, code, i, end, t.muted);
            i = end;
            continue;
        }

        if b == b'"' {
            let end = scan_quoted(code, i, b'"', true);
            let is_key = !code[i..end].contains('\n') && is_json_key_suffix(code, end);
            let color = if is_key { t.secondary } else { t.tertiary };
            push_code_span(&mut job, &mut pending, code, i, end, color);
            i = end;
            continue;
        }

        if b == b'\'' {
            if kind == LangKind::Rust {
                if let Some(end) = is_rust_char_literal(code, i) {
                    push_code_span(&mut job, &mut pending, code, i, end, t.tertiary);
                    i = end;
                    continue;
                }
            } else {
                let end = scan_quoted(code, i, b'\'', true);
                push_code_span(&mut job, &mut pending, code, i, end, t.tertiary);
                i = end;
                continue;
            }
        }

        if b == b'`' && matches!(kind, LangKind::JsTs | LangKind::Shell) {
            let end = scan_quoted(code, i, b'`', false);
            push_code_span(&mut job, &mut pending, code, i, end, t.tertiary);
            i = end;
            continue;
        }

        let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if b.is_ascii_digit() && !prev_is_ident {
            let mut end = i + 1;
            while end < bytes.len() {
                let next = bytes[end];
                let continues = next.is_ascii_alphanumeric()
                    || next == b'_'
                    || (next == b'.' && bytes.get(end + 1).is_some_and(u8::is_ascii_digit))
                    || (matches!(next, b'+' | b'-')
                        && matches!(bytes[end - 1], b'e' | b'E')
                        && bytes.get(end + 1).is_some_and(u8::is_ascii_digit));
                if continues {
                    end += 1;
                } else {
                    break;
                }
            }
            push_code_span(&mut job, &mut pending, code, i, end, t.secondary);
            i = end;
            continue;
        }

        if b.is_ascii_alphabetic()
            || b == b'_'
            || (kind == LangKind::PowerShell
                && b == b'$'
                && bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic))
        {
            let mut end = i + 1;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let word = &code[i..end];
            let color = if is_boolean_or_nil(word) {
                t.secondary
            } else if is_keyword(word, kind) {
                t.primary
            } else {
                t.text
            };
            push_code_span(&mut job, &mut pending, code, i, end, color);
            i = end;
            continue;
        }

        let step = rest.chars().next().map_or(1, char::len_utf8);
        push_code_span(&mut job, &mut pending, code, i, i + step, t.text);
        i += step;
    }

    if let Some((start, end, color)) = pending {
        job.append(&code[start..end], 0., code_format(color));
    }
    job
}

fn code(ui: &mut Ui, t: Theme, language: &str, source: &str, ink: Option<&Ink>) {
    let width = ui.available_width();
    Frame::new()
        .fill(t.raised)
        .corner_radius(shape::list(true, false, 0., 0.))
        .inner_margin(Margin {
            left: 16,
            right: 4,
            top: 4,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.set_width((width - 20.).max(1.));
            ui.horizontal(|ui| {
                let title = if language.is_empty() {
                    tr("Code")
                } else {
                    language
                };
                let action = if width >= 216. { 112. } else { 36. };
                let limit = (ui.available_width() - action - 12.).max(1.);
                let title = elide(ui.painter(), title, ty::label_large(), limit);
                ui.label(
                    RichText::new(title)
                        .font(ty::label_large())
                        .color(t.secondary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.set_max_width(action);
                    copy(ui, t, source)
                });
            });
        });
    let body_width = (width - 32.).max(1.);
    Frame::new()
        .fill(t.container)
        .corner_radius(shape::list(false, true, 0., 0.))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(body_width);
            let trimmed = source.strip_suffix('\n').unwrap_or(source);
            let cached_job = cached_highlight(ui, trimmed, language, t);
            let job = if let Some(ink) = ink {
                let mut tinted = (*cached_job).clone();
                ink.tint(&mut tinted, ui.input(|i| i.time), t.primary);
                tinted
            } else {
                (*cached_job).clone()
            };
            ScrollArea::horizontal()
                .id_salt("code")
                .min_scrolled_width(1.)
                .max_width(body_width)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let galley = ui.fonts(|f| f.layout_job(job));
                    let wide = galley.size().x > body_width;
                    ui.add(egui::Label::new(galley).selectable(true));
                    if wide {
                        ui.add_space(8.);
                    }
                });
        });
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn code_highlight_cache_hits_across_frames_and_invalidates_on_theme_change() {
        let ctx = egui::Context::default();
        crate::design::fonts(&ctx);
        let light = Theme::new(Color32::BLUE, false, false);
        let dark = Theme::new(Color32::BLUE, true, false);
        let markdown = "~~~rust\nfn main() { let x = 42; }\n~~~";

        for (step, (theme, ptr)) in [
            (light, pos2(10., 10.)),
            (light, pos2(80., 60.)),
            (light, pos2(82., 62.)),
            (dark, pos2(82., 62.)),
            (dark, pos2(12., 12.)),
        ]
        .into_iter()
        .enumerate()
        {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 300.))),
                time: Some(step as f64 * 0.05),
                events: vec![egui::Event::PointerMoved(ptr)],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    answer(ui, theme, markdown);
                });
            });
        }

        let (hits, misses) = ctx.data(|d| {
            let c = d
                .get_temp::<HighlightCache>(egui::Id::new("kepik.prose.highlight_cache"))
                .expect("highlight cache populated");
            (c.hits, c.misses)
        });
        assert_eq!(misses, 2, "only initial light and dark frames should lex");
        assert_eq!(hits, 3, "unchanged frames must reuse cached LayoutJob");
    }
}

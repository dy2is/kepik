//! Render selectable Markdown with safe clickable HTTP(S) links and highlighted code.
use super::{copy, elide, label, rail, shape, tr, ty, Ink, Theme};
use egui::{
    cache::{CacheStorage, CacheTrait, ComputerMut, FrameCache, FramePublisher},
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

mod chunks;
mod parse;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(in crate::conversation) use chunks::parsed_bytes;
pub(super) use chunks::reasoning;
pub(in crate::conversation) use chunks::Chunks;

struct Block {
    /// Lists around this block.
    depth: usize,
    quotes: usize,
    /// Lists around the innermost quote, so its rail stays left of them.
    rail: usize,
    /// Drawn in the gutter, so wrapped lines align with the text.
    marker: Option<LayoutJob>,
    /// The item holds paragraphs, not just one line of text.
    loose: bool,
    body: Body,
}

/// What stands above the first block of a part.
#[derive(Clone, Copy, PartialEq)]
enum Above {
    Nothing,
    Heading,
    Text,
}

/// Prose stays within about 85 characters per line. Code and tables may use
/// the whole column.
const MEASURE: f32 = 680.;
/// Room for a list marker, and the indent of one list level.
const GUTTER: f32 = 28.;
const LINE: f32 = 26.;
/// Space between inline code and the edge of its pill.
const CODE_PAD: f32 = 4.;

impl Block {
    fn is_heading(&self) -> bool {
        matches!(self.body, Body::Text { heading: true, .. })
    }

    /// Space between ideas must clearly exceed the space between lines.
    fn gap(&self, above: Above, previous: Option<&Block>) -> f32 {
        let after_heading = previous.map_or(above == Above::Heading, Block::is_heading);
        let text = |b: &Block| matches!(b.body, Body::Text { .. });
        match previous {
            None if above == Above::Nothing => 0.,
            _ if self.is_heading() => 22.,
            _ if after_heading => 6.,
            Some(p) if self.depth > 0 && p.depth > 0 && text(self) && text(p) => {
                if self.loose || self.marker.is_none() {
                    8.
                } else {
                    4.
                }
            }
            _ if self.marker.is_some() => 8.,
            _ => 14.,
        }
    }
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
    /// Longest cell and longest word of each column, in characters.
    lengths: Vec<(usize, usize)>,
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
        #[cfg(test)]
        chunks::PARSED.with(|n| n.set(n.get() + text.len()));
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

/// Inline code to draw on a pill, as character ranges. The text engine can only
/// fill the whole line behind it, and it aligns the two fonts by their tops.
/// Move the code onto the baseline of the words around it instead.
fn code_spans(ui: &Ui, job: &mut LayoutJob) -> Vec<Range<usize>> {
    let ascent = |font: &FontId| {
        let galley = ui.fonts(|f| f.layout_no_wrap("x".into(), font.clone(), Color32::WHITE));
        galley.rows[0].glyphs[0].font_ascent
    };
    let mut spans: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    for i in 0..job.sections.len() {
        let end = start + job.text[job.sections[i].byte_range.clone()].chars().count();
        if job.sections[i].format.background != Color32::TRANSPARENT {
            let is_text = |s: &&egui::text::LayoutSection| {
                s.format.background == Color32::TRANSPARENT && !s.byte_range.is_empty()
            };
            let words = job.sections[..i].iter().rev().find(is_text);
            let words = words.or_else(|| job.sections[i..].iter().find(is_text));
            let words = words.map_or_else(ty::body_large, |s| s.format.font_id.clone());
            let format = &mut job.sections[i].format;
            format.background = Color32::TRANSPARENT;
            if let Some(line) = format.line_height {
                let lower = ascent(&words) - ascent(&format.font_id);
                format.line_height = Some(line - lower.max(0.));
            }
            match spans.last_mut() {
                Some(last) if last.end == start => last.end = end,
                _ => spans.push(start..end),
            }
        }
        start = end;
    }
    spans
}

/// The pills behind `spans`, one per line that a span covers.
fn code_pills(galley: &Galley, origin: Pos2, spans: &[Range<usize>]) -> Vec<Rect> {
    let mut pills = Vec::new();
    let mut start = 0;
    for row in &galley.rows {
        let end = start + row.glyphs.len();
        for span in spans.iter().filter(|s| s.start < end && s.end > start) {
            let glyphs = &row.glyphs[span.start.max(start) - start..span.end.min(end) - start];
            let (first, last) = (&glyphs[0], &glyphs[glyphs.len() - 1]);
            let at = origin + row.pos.to_vec2();
            let baseline = at.y + first.pos.y;
            let size = first.font_height;
            pills.push(Rect::from_min_max(
                pos2(at.x + first.pos.x - CODE_PAD, baseline - size * 0.86),
                pos2(at.x + last.max_x() + CODE_PAD, baseline + size * 0.32),
            ));
        }
        start = end + usize::from(row.ends_with_newline);
    }
    pills
}

fn find_text_shape(shape: &Shape) -> Option<(Arc<Galley>, Pos2)> {
    match shape {
        Shape::Text(txt) => Some((txt.galley.clone(), txt.pos)),
        Shape::Vec(items) => items.iter().rev().find_map(find_text_shape),
        _ => None,
    }
}

// egui caches individual paragraphs, but reassembles every line when the
// live tint changes. Group complete lines behind the moving tail so the
// font cache can reuse their combined layout. Keep a single selectable label.
fn live_layout(ui: &Ui, job: LayoutJob) -> Arc<Galley> {
    ui.fonts(|fonts| {
        layout_groups(job, 32, fonts.pixels_per_point(), |part| {
            fonts.layout_job(part)
        })
    })
}

// Match epaint's whole-pixel wrap width and paragraph boundaries. Each
// paragraph is measured independently for cold history. Cached groups
// already do this internally, so never end one on an empty paragraph.
fn layout_groups(
    mut job: LayoutJob,
    lines: usize,
    scale: f32,
    mut layout: impl FnMut(LayoutJob) -> Arc<Galley>,
) -> Arc<Galley> {
    job.wrap.max_width = job.wrap.max_width.round();
    if !job.break_on_newline || job.wrap.max_rows != usize::MAX || !job.text.contains('\n') {
        return layout(job);
    }
    let mut breaks = job
        .text
        .match_indices('\n')
        .skip(lines - 1)
        .step_by(lines)
        .map(|(i, _)| i)
        .filter(|&i| i + 1 < job.text.len() && (lines == 1 || !job.text[..i].ends_with('\n')))
        .peekable();
    if lines > 1 && breaks.peek().is_none() {
        return layout(job);
    }
    let mut start = 0;
    let mut parts = Vec::new();
    for end in breaks.chain(std::iter::once(job.text.len())) {
        let left = job.sections.partition_point(|s| s.byte_range.end <= start);
        let right = job.sections.partition_point(|s| s.byte_range.start <= end);
        let sections = job.sections[left..right]
            .iter()
            .map(|s| {
                let mut section = s.clone();
                if s.byte_range.start < start {
                    section.leading_space = 0.;
                }
                section.byte_range =
                    s.byte_range.start.saturating_sub(start)..s.byte_range.end.min(end) - start;
                section
            })
            .collect();
        let part = LayoutJob {
            text: job.text[start..end].to_owned(),
            sections,
            wrap: job.wrap.clone(),
            break_on_newline: job.break_on_newline,
            halign: job.halign,
            justify: job.justify,
            first_row_min_height: if start == 0 {
                job.first_row_min_height
            } else {
                0.
            },
            round_output_to_gui: job.round_output_to_gui,
        };
        parts.push(layout(part));
        start = end + 1;
    }
    Arc::new(Galley::concat(Arc::new(job), &parts, scale))
}

// Only the reuse decision is hashed here. A collision can cause extra
// caching, never substitution of text, syntax or geometry.
fn repeated(caches: &mut CacheStorage, key: egui::Id) -> bool {
    let recent = caches.cache::<FramePublisher<egui::Id, ()>>();
    let seen = recent.get(&key).is_some();
    recent.set(key, ());
    seen
}

// Cold history and width changes measure the entire transcript once. Keep
// the heights, but avoid retaining every glyph and mesh until the next pass.
// The first row can be above the clip even for a partly visible answer.
fn history_layout(ui: &Ui, job: LayoutJob) -> Arc<Galley> {
    if ui.clip_rect().y_range().contains(ui.cursor().top()) {
        return ui.fonts(|fonts| fonts.layout_job(job));
    }

    let fonts = ui.fonts(Clone::clone);
    ui.memory_mut(|m| {
        let mut reused = |part: &LayoutJob| {
            let key = egui::Id::new((&part.text, part.wrap.max_width.round().to_bits()));
            repeated(&mut m.caches, key)
        };
        if reused(&job) {
            return fonts.layout_job(job);
        }

        // Different answers can still share many unchanged lines of code.
        // Do not count a one-paragraph job twice in the same measurement.
        let length = job.text.len();
        layout_groups(job, 1, fonts.pixels_per_point(), |part| {
            if part.text.len() != length && reused(&part) {
                fonts.layout_job(part)
            } else {
                Arc::new(egui::epaint::text::layout(
                    &mut fonts.lock().fonts,
                    Arc::new(part),
                ))
            }
        })
    })
}

fn text_label(ui: &mut Ui, t: Theme, mut job: LayoutJob, links: &[LinkSpan], ink: Option<&Ink>) {
    let code = code_spans(ui, &mut job);
    if code.is_empty() {
        return linked_label(ui, t, job, links, ink);
    }
    // Reserve the place behind the text, then fill it once the text has one.
    let slot = ui.painter().add(Shape::Noop);
    linked_label(ui, t, job, links, ink);
    let text = ui.ctx().graphics(|g| {
        let mut shapes = g.get(ui.layer_id())?.all_entries().skip(slot.0 + 1);
        shapes.find_map(|entry| find_text_shape(&entry.shape))
    });
    if let Some((galley, origin)) = text {
        let pills = code_pills(&galley, origin, &code);
        let pills = pills
            .into_iter()
            .map(|r| Shape::rect_filled(r, shape::XS, t.raised));
        ui.painter().set(slot, Shape::Vec(pills.collect()));
    }
}

fn linked_label(ui: &mut Ui, t: Theme, mut job: LayoutJob, links: &[LinkSpan], ink: Option<&Ink>) {
    if let Some(ink) = ink {
        ink.tint(&mut job, ui.input(|i| i.time), t.primary);
    }
    let show = |ui: &mut Ui| {
        if ink.is_some_and(Ink::active) && job.text.len() >= 2048 {
            crate::emoji::label_with(ui, job, live_layout)
        } else if ink.is_none() {
            crate::emoji::label_with(ui, job, history_layout)
        } else {
            label(ui, job)
        }
    };
    if links.is_empty() {
        show(ui);
        return;
    }
    let layer = ui.layer_id();
    let before = ui
        .ctx()
        .graphics(|g| g.get(layer).map_or(0, |l| l.all_entries().count()));
    let response = show(ui);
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
    render_part(ui, t, text, ink, Above::Nothing);
}

fn render_part(ui: &mut Ui, t: Theme, text: &str, ink: Option<&Ink>, above: Above) {
    // Only the streaming message or a palette change needs a fresh parse.
    type Answers = FrameCache<Arc<Vec<Block>>, Markdown>;
    let blocks = ui.memory_mut(|m| m.caches.cache::<Answers>().get((text, Palette::from(t))));
    for (i, block) in blocks.iter().enumerate() {
        let ink = ink.filter(|_| i + 1 == blocks.len());
        let room = (ui.available_width() - 168.).max(0.);
        let quoted = block.quotes.min(3) as f32 * 16.;
        let mut inset = (block.depth.min(4) as f32 * GUTTER + quoted).min(room);
        if block.marker.is_some() {
            inset = inset.max(GUTTER);
        }
        let gap = block.gap(above, i.checked_sub(1).map(|i| &blocks[i]));
        if gap > 0. {
            ui.add_space(gap);
        }
        // A single child UI gives each block a stable ID and its inset.
        let mut bounds = ui.available_rect_before_wrap();
        let left = bounds.left();
        bounds.min.x += inset;
        if matches!(block.body, Body::Text { .. }) {
            bounds.max.x = bounds.max.x.min(left + MEASURE.max(inset + 168.));
        }
        if let Some(marker) = &block.marker {
            let gutter = Rect::from_min_max(
                pos2(bounds.left() - GUTTER, bounds.top()),
                pos2(bounds.left() - 8., bounds.bottom()),
            );
            // The child draws in the gutter without moving this cursor.
            let mut side = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt((i, "marker"))
                    .max_rect(gutter)
                    .layout(Layout::top_down(Align::Max)),
            );
            let galley = side.fonts(|f| f.layout_job(marker.clone()));
            side.add(egui::Label::new(galley).selectable(true));
        }
        let mut rect = ui
            .scope_builder(
                egui::UiBuilder::new().id_salt(i).max_rect(bounds),
                |ui| match &block.body {
                    Body::Text { job, links, .. } => text_label(ui, t, job.clone(), links, ink),
                    Body::Code { language, source } => code(ui, t, language, source, ink),
                    Body::Rule => {
                        ui.separator();
                    }
                    Body::Table(table) => table.show(ui, t),
                },
            )
            .response
            .rect;
        rect.min.x = left;
        // The working indicator can be clipped while the last visible
        // text is still settling. Own the wake until Ink clears the tint.
        if ink.is_some_and(Ink::active)
            && matches!(block.body, Body::Text { .. } | Body::Code { .. })
            && ui.is_rect_visible(rect)
        {
            crate::design::motion::request_repaint_if_visible(ui.ctx(), None);
        }
        let quoted = (block.rail.min(4) as f32 * GUTTER + quoted).min(room);
        if block.quotes > 0 && quoted > 6. {
            rail(ui, rect, left + quoted - 10., t.secondary);
        }
    }
}

impl Table {
    /// A short column stays narrow and leaves the room to the one with
    /// sentences. Widths come from the text and the viewport, never from the
    /// active row or hover state.
    fn widths(&self, width: f32) -> Vec<f32> {
        let size = |chars: usize, most: f32| (chars as f32 * 7.6 + 26.).clamp(64., most);
        // Keep short values like "10 min" together in a compact table.
        let least =
            |&(length, word): &(usize, usize)| size(if length <= 7 { length } else { word }, 200.);
        let wanted = |c: &(usize, usize)| size(c.0, 420.).max(least(c));
        let (min, full) = (
            self.lengths.iter().map(least).sum::<f32>(),
            self.lengths.iter().map(wanted).sum::<f32>(),
        );
        let share = ((width - min) / (full - min).max(1.)).clamp(0., 1.);
        let grow = (width / full.max(1.)).max(1.);
        self.lengths
            .iter()
            .map(|c| (least(c) + (wanted(c) - least(c)) * share) * grow)
            .collect()
    }

    fn show(&self, ui: &mut Ui, t: Theme) {
        let width = ui.available_width();
        let widths = self.widths(width);
        let total = widths.iter().sum::<f32>();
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
                                for ((cell_item, align), &column) in
                                    row.iter().zip(&self.columns).zip(&widths)
                                {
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
                                                .inner_margin(Margin::symmetric(12, 9))
                                                .show(ui, |ui| {
                                                    ui.set_width(column - 24.);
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
                if total > width + 1. {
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

struct CachedHighlight {
    last_used: u64,
    lang: String,
    job: Arc<LayoutJob>,
}

#[derive(Default)]
struct HighlightCache {
    tick: u64,
    previous: u64,
    entries: HashMap<CodeCacheKey, CachedHighlight>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl CacheTrait for HighlightCache {
    fn update(&mut self) {
        // Keep unchanged blocks, not one full layout job per streamed prefix.
        self.entries
            .retain(|_, entry| entry.last_used > self.previous);
        self.previous = self.tick;
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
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
    if let Some(job) = ui.memory_mut(|m| m.caches.cache::<HighlightCache>().get(&key, code, lang)) {
        return job;
    }
    let job = Arc::new(highlight_code(code, lang, t));
    let visible = ui.clip_rect().y_range().contains(ui.cursor().top());
    ui.memory_mut(|m| {
        if visible || repeated(&mut m.caches, egui::Id::new(key)) {
            m.caches
                .cache::<HighlightCache>()
                .insert(key, lang, Arc::clone(&job));
        }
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
            let mut job = Arc::unwrap_or_clone(cached_highlight(ui, trimmed, language, t));
            if let Some(ink) = ink {
                ink.tint(&mut job, ui.input(|i| i.time), t.primary);
            }
            ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
            ScrollArea::horizontal()
                .id_salt("code")
                .min_scrolled_width(1.)
                .max_width(body_width)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let galley = if ink.is_some_and(Ink::active) && job.text.len() >= 2048 {
                        live_layout(ui, job)
                    } else if ink.is_none() {
                        history_layout(ui, job)
                    } else {
                        ui.fonts(|f| f.layout_job(job))
                    };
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
    fn measuring_history_does_not_cache_every_answer_and_code_block() {
        let ctx = egui::Context::default();
        crate::design::fonts(&ctx);
        let theme = Theme::new(Color32::BLUE, false, false);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add_space(ui.clip_rect().height() + 50.);
                let mut baseline = 0;
                for n in 0..=16 {
                    let body =
                        format!("Answer {n}  \nsecond line {n}\n\n~~~rust\nlet value = {n};\n~~~");
                    answer(ui, theme, &body);
                    if n == 0 {
                        baseline = ui.fonts(|f| f.num_galleys_in_cache());
                    }
                }
                // Allow shared UI labels but no extra galley per answer.
                assert!(ui.fonts(|f| f.num_galleys_in_cache()) < baseline + 16);
            });
        });
    }

    #[test]
    fn clipped_history_only_retains_reused_layouts_at_the_same_width() {
        let ctx = egui::Context::default();
        crate::design::fonts(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut job = LayoutJob::default();
                job.append(
                    "A long line repeated in history.\nSecond line",
                    0.,
                    TextFormat::default(),
                );
                job.wrap.max_width = 180.;
                let visible = history_layout(ui, job.clone());
                assert!(Arc::ptr_eq(
                    &visible,
                    &ui.fonts(|f| f.layout_job(job.clone()))
                ));

                let y = ui.cursor().top();
                for (offset, width) in [(100., 110.51), (-100., 180.25)] {
                    ui.set_clip_rect(Rect::from_min_size(pos2(0., y + offset), vec2(200., 40.)));
                    job.wrap.max_width = width;
                    let size = || ui.fonts(|f| f.num_galleys_in_cache());
                    let before = size();
                    let first = history_layout(ui, job.clone());
                    assert_eq!(size(), before);
                    job.wrap.max_width = width.round();
                    let repeated = history_layout(ui, job.clone());
                    let native = ui.fonts(|f| f.layout_job(job.clone()));
                    assert!(Arc::ptr_eq(&repeated, &native));
                    assert_eq!(first, native);
                    assert!(!Arc::ptr_eq(&first, &native));
                }
            });
        });
    }

    #[test]
    fn history_measurements_match_native_bounds_at_fractional_scales() {
        for scale in [0.8, 1.1, 1.25, 1.5, 1.75] {
            let ctx = egui::Context::default();
            crate::design::fonts(&ctx);
            ctx.set_pixels_per_point(scale);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add_space(ui.clip_rect().height() + 50.);
                    for n in 1..16 {
                        let mut job = LayoutJob::default();
                        job.append(
                            &"first line\n\nA wrapped sentence 🎨\n".repeat(n),
                            0.,
                            TextFormat::default(),
                        );
                        for width in [48.4, 110.51, 190.25, f32::INFINITY] {
                            job.wrap.max_width = width;
                            let first = history_layout(ui, job.clone());
                            let native = ui.fonts(|f| f.layout_job(job.clone()));
                            assert_eq!(first, native, "scale {scale} width {width}, {n} repeats");
                        }
                    }
                });
            });
        }
    }

    #[test]
    fn appending_stream_text_reuses_the_first_layout_group() {
        let ctx = egui::Context::default();
        crate::design::fonts(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut job = LayoutJob::default();
                job.append(
                    &"first line of a long reply\n".repeat(90),
                    0.,
                    TextFormat::default(),
                );
                let first = live_layout(ui, job.clone());
                job.append("next", 0., TextFormat::default());
                let next = live_layout(ui, job.clone());
                assert!(Arc::ptr_eq(&first.rows[0].row, &next.rows[0].row));
                let expected = ui.fonts(|f| f.layout_job(job));
                assert_eq!(next.rows.len(), expected.rows.len());
                for (a, b) in next.rows.iter().zip(&expected.rows) {
                    assert_eq!(a, b);
                }
            });
        });
    }

    #[test]
    fn live_layout_matches_full_label_across_breaks_styles_and_scales() {
        let ctx = egui::Context::default();
        crate::design::fonts(&ctx);
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            ctx.set_pixels_per_point(scale);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for lines in [32, 33, 64, 65, 128, 141] {
                        let mut job = LayoutJob::default();
                        for n in 0..lines {
                            let text = if n % 17 == 0 {
                                "\n"
                            } else {
                                "Écrans 界 e\u{301} / wrapped long line\n"
                            };
                            job.append(
                                text,
                                0.,
                                TextFormat {
                                    italics: n % 3 == 0,
                                    color: Color32::from_rgb(0, n, 0),
                                    ..Default::default()
                                },
                            );
                        }
                        for width in [111.25, f32::INFINITY] {
                            job.wrap.max_width = width;
                            let expected = ui.fonts(|f| f.layout_job(job.clone()));
                            let got = live_layout(ui, job.clone());
                            assert_eq!(got.job, expected.job);
                            assert_eq!(got.rect, expected.rect);
                            assert_eq!(got.mesh_bounds, expected.mesh_bounds);
                            assert_eq!(got.rows.len(), expected.rows.len());
                            for (a, b) in got.rows.iter().zip(&expected.rows) {
                                assert_eq!(a, b);
                            }
                        }
                    }
                });
            });
        }
    }

    #[test]
    fn highlighting_only_keeps_the_live_prefix_and_other_used_blocks() {
        let ctx = egui::Context::default();
        let theme = Theme::new(Color32::BLUE, false, false);
        let len = || ctx.memory_mut(|m| m.caches.cache::<HighlightCache>().entries.len());
        let mut stable = None;
        for i in 0..5 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let pinned = cached_highlight(ui, "let keep = 1;", "rust", theme);
                    if let Some(previous) = stable.replace(pinned.clone()) {
                        assert!(Arc::ptr_eq(&pinned, &previous));
                    }
                    let body = "return 42;\n".repeat(i + 1);
                    let growing = cached_highlight(ui, &body, "rust", theme);
                    assert_eq!(growing.text, body);
                });
            });
            assert_eq!(len(), 2);
        }
        let _ = ctx.run(Default::default(), |_| {});
        assert_eq!(len(), 0);
    }

    #[test]
    fn clipped_code_is_cached_only_on_reuse_and_never_just_by_hash() {
        let ctx = egui::Context::default();
        let theme = Theme::new(Color32::BLUE, false, false);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add_space(ui.clip_rect().height() + 50.);
                let code = "let answer = 42;";
                let read = || cached_highlight(ui, code, "rust", theme);
                let first = read();
                assert_eq!(Arc::strong_count(&first), 1);
                let again = read();
                assert!(Arc::ptr_eq(&again, &read()));
                assert_eq!(again, first);
                let key = HighlightCache::key(code, "rust", theme);
                ctx.memory_mut(|m| {
                    let cache = m.caches.cache::<HighlightCache>();
                    assert!(cache.get(&key, "other text", "rust").is_none());
                    assert!(cache.get(&key, code, "python").is_none());
                });
            });
        });
    }

    #[test]
    fn clipped_replies_reuse_shared_lines_without_storing_whole_replies() {
        let ctx = egui::Context::default();
        crate::design::fonts(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add_space(ui.clip_rect().height() + 50.);
                let size = || ui.fonts(|f| f.num_galleys_in_cache());
                let initial = size();
                for n in 0..5 {
                    let mut job = LayoutJob::default();
                    job.append(
                        &format!("Header {n}\nlet total = 42;"),
                        0.,
                        TextFormat::default(),
                    );
                    let measured = history_layout(ui, job.clone());
                    assert_eq!(measured.job.text, job.text);
                    assert_eq!(size(), initial + usize::from(n > 0));
                }
                let mut single = LayoutJob::default();
                single.append("A single new line", 0., TextFormat::default());
                history_layout(ui, single);
                assert_eq!(size(), initial + 1);
            });
        });
    }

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

        let (hits, misses) = ctx.memory_mut(|m| {
            let c = m.caches.cache::<HighlightCache>();
            (c.hits, c.misses)
        });
        assert_eq!(misses, 2, "only initial light and dark frames should lex");
        assert_eq!(hits, 3, "unchanged frames must reuse cached LayoutJob");
    }
}

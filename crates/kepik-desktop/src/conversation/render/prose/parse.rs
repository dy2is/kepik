//! CommonMark + GFM, projected into bounded layout primitives and safe HTTP(S) links.
//! No HTML interpretation, resource requests, arbitrary URI schemes or executable tasks.
use super::{ty, Block, Body, Cell, LinkSpan, Palette, Table, CODE_PAD, LINE};
use crate::design::bold;
use egui::{text::LayoutJob, FontId, Stroke, TextFormat};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::mem::take;

struct ActiveLink {
    byte_start: usize,
    char_start: usize,
    url: String,
    clickable: bool,
}

#[derive(Default)]
struct Reader {
    blocks: Vec<Block>,
    job: LayoutJob,
    links: Vec<LinkSpan>,
    lists: Vec<Option<u64>>,
    /// The number of lists around each open quote.
    quotes: Vec<usize>,
    loose: bool,
    heading: usize,
    strong: usize,
    emphasis: usize,
    strike: usize,
    active_links: Vec<ActiveLink>,
    marker: Option<String>,
    marker_color: egui::Color32,
    header: bool,
    table: Table,
    code: Option<(String, String)>,
}

pub(super) fn is_safe_http_url(url: &str) -> bool {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let rest = if let Some(prefix) = url.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")) {
        &url[prefix.len()..]
    } else if let Some(prefix) = url.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")) {
        &url[prefix.len()..]
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
}

fn text_format(font_id: FontId, color: egui::Color32) -> TextFormat {
    TextFormat {
        font_id,
        color,
        line_height: Some(LINE),
        ..Default::default()
    }
}

impl Reader {
    fn push(&mut self, body: Body) {
        self.blocks.push(Block {
            depth: self.lists.len(),
            quotes: self.quotes.len(),
            rail: self.quotes.last().copied().unwrap_or(0),
            marker: self.marker.take().map(|text| {
                let mut job = LayoutJob::default();
                let color = self.marker_color;
                job.append(&text, 0., text_format(ty::title_medium(), color));
                job
            }),
            loose: self.loose,
            body,
        });
    }

    /// An item without text of its own still shows its marker.
    fn empty_item(&mut self, p: Palette) {
        if self.marker.is_some() {
            self.append(p, " ", false);
            self.flush();
        }
    }

    fn flush(&mut self) {
        if !self.job.text.is_empty() {
            let job = take(&mut self.job);
            let links = take(&mut self.links);
            self.push(Body::Text {
                job,
                links,
                heading: self.heading > 0,
            });
        } else {
            self.links.clear();
        }
    }

    fn append(&mut self, p: Palette, text: &str, mono: bool) {
        let (font, height) = match self.heading {
            1 => (ty::emphasized(ty::headline_small()), 32.),
            2 => (ty::emphasized(ty::title_large()), 28.),
            3 => (bold(18.), LINE),
            4 => (ty::emphasized(ty::title_medium()), 24.),
            5 => (ty::title_medium(), 24.),
            6 => (ty::emphasized(ty::title_small()), 20.),
            _ if self.header => (ty::title_small(), 20.),
            _ if !self.table.rows.is_empty() => (ty::body_medium(), 21.),
            _ => (ty::body_large(), LINE),
        };
        let clickable = self.active_links.iter().any(|link| link.clickable);
        let color = if clickable { p.primary } else { p.text };
        let format = TextFormat {
            font_id: if mono {
                FontId::monospace((font.size - 1.).max(14.))
            } else if self.strong > 0 {
                bold(font.size)
            } else {
                font
            },
            background: if mono {
                p.container
            } else {
                egui::Color32::TRANSPARENT
            },
            line_height: Some(height),
            color,
            italics: self.emphasis > 0,
            strikethrough: if self.strike > 0 {
                Stroke::new(1_f32, color)
            } else {
                Stroke::NONE
            },
            ..Default::default()
        };
        // A hard break already separates the rows. Avoid creating two
        // new layout sections per line when the style stays the same.
        // Keep inline boundaries: merging them can change pair kerning.
        if text == "\n" || self.job.text.ends_with('\n') {
            if let Some(last) = self.job.sections.last_mut() {
                if last.format == format {
                    self.job.text.push_str(text);
                    last.byte_range.end = self.job.text.len();
                    return;
                }
            }
        }
        // Room for the pill, on both sides of the code.
        let after_code = self.job.sections.last().is_some_and(|last| {
            last.format.background != egui::Color32::TRANSPARENT && !self.job.text.ends_with('\n')
        });
        let space = if mono != after_code { CODE_PAD } else { 0. };
        self.job.append(text, space, format);
    }

    fn consume(&mut self, p: Palette, event: Event<'_>) {
        use Event::{End, Start};
        match event {
            Start(Tag::Heading { level, .. }) => self.heading = level as usize,
            Start(Tag::List(start)) => {
                self.flush();
                self.empty_item(p);
                self.lists.push(start);
            }
            Start(Tag::Item) => {
                self.marker = Some(if let Some(Some(n)) = self.lists.last_mut() {
                    let marker = format!("{n}.");
                    *n = n.saturating_add(1);
                    marker
                } else {
                    "•".into()
                });
                self.loose = false;
            }
            Start(Tag::Paragraph) => self.loose = !self.lists.is_empty(),
            Start(Tag::BlockQuote(_)) => {
                self.flush();
                self.quotes.push(self.lists.len());
            }
            Start(Tag::CodeBlock(kind)) => {
                self.flush();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Start(Tag::Table(columns)) => {
                self.flush();
                self.table.columns = columns;
            }
            Start(Tag::TableHead | Tag::TableRow) => {
                self.header = matches!(event, Start(Tag::TableHead));
                self.table.rows.push(Vec::new());
            }
            Start(Tag::Strong) => self.strong += 1,
            Start(Tag::Emphasis) => self.emphasis += 1,
            Start(Tag::Strikethrough) => self.strike += 1,
            Start(Tag::Link { dest_url, .. }) => {
                let url = dest_url.into_string();
                let clickable = is_safe_http_url(&url);
                self.active_links.push(ActiveLink {
                    byte_start: self.job.text.len(),
                    char_start: self.job.text.chars().count(),
                    url,
                    clickable,
                });
            }
            Start(Tag::Image { dest_url, .. }) => {
                self.active_links.push(ActiveLink {
                    byte_start: self.job.text.len(),
                    char_start: self.job.text.chars().count(),
                    url: dest_url.into_string(),
                    clickable: false,
                });
            }
            End(TagEnd::Strong) => self.strong -= 1,
            End(TagEnd::Emphasis) => self.emphasis -= 1,
            End(TagEnd::Strikethrough) => self.strike -= 1,
            End(TagEnd::Link | TagEnd::Image) => {
                if let Some(link) = self.active_links.pop() {
                    if link.clickable {
                        if self.job.text[link.byte_start..].is_empty() {
                            self.append(p, &link.url, false);
                        }
                        let char_end = self.job.text.chars().count();
                        if char_end > link.char_start {
                            self.links.push(LinkSpan {
                                chars: link.char_start..char_end,
                                url: link.url,
                            });
                        }
                    } else {
                        let label = &self.job.text[link.byte_start..];
                        if label != link.url && !link.url.is_empty() {
                            let dest = if label.is_empty() {
                                link.url
                            } else {
                                format!(" ({})", link.url)
                            };
                            self.job.append(
                                &dest,
                                0.,
                                TextFormat {
                                    font_id: ty::body_medium(),
                                    color: p.muted,
                                    line_height: Some(20.),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
            }
            End(TagEnd::Heading(_)) => {
                self.flush();
                self.heading = 0;
            }
            End(TagEnd::Item) => {
                self.flush();
                self.empty_item(p);
            }
            End(TagEnd::Paragraph | TagEnd::HtmlBlock) => self.flush(),
            End(TagEnd::BlockQuote(_)) => {
                self.flush();
                self.quotes.pop();
            }
            End(TagEnd::List(_)) => {
                self.flush();
                self.lists.pop();
                self.loose = false;
            }
            End(TagEnd::CodeBlock) => {
                if let Some((language, source)) = self.code.take() {
                    self.push(Body::Code { language, source });
                }
            }
            End(TagEnd::TableCell) => {
                if let Some(row) = self.table.rows.last_mut() {
                    row.push(Cell {
                        job: take(&mut self.job),
                        links: take(&mut self.links),
                    });
                }
            }
            End(TagEnd::TableHead) => self.header = false,
            End(TagEnd::Table) => {
                let mut table = take(&mut self.table);
                table.lengths = (0..table.columns.len())
                    .map(|n| {
                        let cells = table.rows.iter().filter_map(|row| row.get(n));
                        cells.fold((0, 0), |(all, word), cell| {
                            let text = &cell.job.text;
                            let longest = text.split_whitespace().map(|w| w.chars().count()).max();
                            (
                                all.max(text.chars().count()),
                                word.max(longest.unwrap_or(0)),
                            )
                        })
                    })
                    .collect();
                self.push(Body::Table(table));
            }
            Event::Text(text) => {
                if let Some((_, source)) = &mut self.code {
                    source.push_str(&text);
                } else {
                    self.append(p, &keep_marks(&text), false);
                }
            }
            Event::Code(text) | Event::InlineHtml(text) | Event::Html(text) => {
                self.append(p, &text, true)
            }
            Event::SoftBreak => self.append(p, " ", false),
            Event::HardBreak => self.append(p, "\n", false),
            Event::Rule => {
                self.flush();
                self.push(Body::Rule);
            }
            Event::TaskListMarker(done) => {
                self.marker = Some(if done { "☑".into() } else { "☐".into() })
            }
            _ => {}
        }
    }
}

/// French puts a space before `:` or `%` and inside `« »`. Make it one that
/// cannot break, so that a line never starts with a lone mark.
pub(super) fn keep_marks(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut before = None;
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        let mut ahead = rest.clone();
        let mark = ahead.next().is_some_and(|c| ":;!?%€»".contains(c))
            && ahead.next().is_none_or(|c| !c.is_alphanumeric())
            && before.is_none_or(|c: char| c.is_alphanumeric() || ")»\"'’”…".contains(c));
        kept.push(if c == ' ' && (mark || before == Some('«')) {
            '\u{a0}'
        } else {
            c
        });
        before = Some(c);
    }
    kept
}

pub(super) fn parse(text: &str, p: Palette) -> Vec<Block> {
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut reader = Reader {
        marker_color: p.primary,
        ..Default::default()
    };
    for event in Parser::new_ext(text, opts) {
        reader.consume(p, event);
    }
    reader.flush();
    let mut blocks = reader.blocks;
    // Many models write a title as a short bold line. Give it the space of one,
    // but only once something follows: a streamed line can still go on.
    if let Some((_, titles)) = blocks.split_last_mut() {
        titles.iter_mut().for_each(mark_bold_title);
    }
    blocks
}

/// Longer bold lines are a point to stress, not a title.
const TITLE: usize = 80;

fn mark_bold_title(block: &mut Block) {
    if block.depth > 0 || block.marker.is_some() {
        return;
    }
    if let Body::Text { job, heading, .. } = &mut block.body {
        let strong = bold(ty::body_large().size);
        *heading |= !job.text.contains('\n')
            && job.text.chars().count() <= TITLE
            && job.sections.iter().all(|s| s.format.font_id == strong);
    }
}

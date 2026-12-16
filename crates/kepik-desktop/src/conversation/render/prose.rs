//! Render selectable Markdown. Keep tool output and user input literal.
use super::{copy, elide, label, rail, shape, tr, ty, Ink, Theme};
use egui::{
    cache::{ComputerMut, FrameCache},
    text::LayoutJob,
    vec2, Align, Color32, FontId, Frame, Layout, Margin, RichText, ScrollArea, Ui,
};
use pulldown_cmark::Alignment;
use std::sync::Arc;

mod parse;
#[cfg(test)]
mod tests;

struct Block {
    depth: usize,
    quotes: usize,
    body: Body,
}

enum Body {
    Text { job: LayoutJob, heading: bool },
    Code { language: String, source: String },
    Rule,
    Table(Table),
}

#[derive(Default)]
struct Table {
    columns: Vec<Alignment>,
    rows: Vec<Vec<LayoutJob>>,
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

fn text_label(ui: &mut Ui, t: Theme, mut job: LayoutJob, ink: Option<&Ink>) {
    if let Some(ink) = ink {
        ink.tint(&mut job, ui.input(|i| i.time), t.primary);
    }
    label(ui, job);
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
                    Body::Text { job, .. } => {
                        text_label(ui, t, job.clone(), ink);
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
                                for (job, align) in row.iter().zip(&self.columns) {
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
                                                    if !job.text.is_empty() {
                                                        let mut cell = job.clone();
                                                        cell.halign = align;
                                                        label(ui, cell);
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
    Frame::new()
        .fill(t.container)
        .corner_radius(shape::list(false, true, 0., 0.))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width((width - 32.).max(1.));
            let job = LayoutJob::simple_format(
                source.strip_suffix('\n').unwrap_or(source).to_owned(),
                egui::TextFormat {
                    font_id: FontId::monospace(14.),
                    line_height: Some(20.),
                    color: t.text,
                    ..Default::default()
                },
            );
            text_label(ui, t, job, ink);
        });
}

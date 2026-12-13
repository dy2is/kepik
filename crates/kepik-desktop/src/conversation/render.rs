//! Material transcript. Reserve tonal containment for the prompt, code and
//! related tool calls. Keep the answer itself on the reading surface.
use super::{Activity, Conversation, Row, Status};
use crate::design::{bold, control, elide, Kind, Theme};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Label, Layout,
    Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType,
};
use egui_phosphor::regular as icon;
use std::time::Duration;

mod prose;

impl Conversation {
    pub fn show(&mut self, ui: &mut Ui, theme: &Theme) {
        let t = *theme;
        let scroll = ScrollArea::vertical()
            .id_salt(("transcript", self.session.clone()))
            .stick_to_bottom(true)
            .animated(t.motion)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = (ui.available_width() - 32.).clamp(1., 760.);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(width, 0.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.spacing_mut().item_spacing.y = 2.;
                            ui.add_space(if width < 500. { 3. } else { 16. });
                            for i in 0..self.rows.len() {
                                let first = i == 0 || !matches!(self.rows[i - 1], Row::Activity(_));
                                let last = !matches!(self.rows.get(i + 1), Some(Row::Activity(_)));
                                ui.push_id((&self.session, i), |ui| match &mut self.rows[i] {
                                    Row::User(s) => user(ui, t, s),
                                    Row::Assistant(s) if !s.is_empty() => {
                                        prose::answer(ui, t, s);
                                        ui.add_space(10.);
                                    }
                                    Row::Assistant(_) => {}
                                    Row::Activity(item) => activity(ui, t, item, first, last),
                                    Row::Error(s) => notice(ui, t.error, icon::WARNING, s),
                                    Row::Note(s) => notice(ui, t.muted, icon::INFO, s),
                                });
                            }
                            if let Some(reason) = self.blocked_reason() {
                                notice(ui, t.error, icon::WARNING, reason);
                            } else if self.running && self.streaming.is_none() {
                                notice(ui, t.primary, icon::CIRCLE_DASHED, "Working");
                            }
                            ui.add_space(if width < 500. { 2. } else { 18. });
                            if std::mem::take(&mut self.jump) {
                                ui.scroll_to_cursor(Some(Align::BOTTOM));
                            }
                        },
                    );
                });
            });
        if scroll.content_size.y - scroll.inner_rect.height() - scroll.state.offset.y > 88. {
            let rect = Rect::from_center_size(
                scroll.inner_rect.center_bottom() - vec2(0., 32.),
                vec2(118., 40.),
            );
            if scroll.inner_rect.contains_rect(rect) {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    if control(ui, t, icon::ARROW_DOWN, "Latest", Kind::Tonal, rect.size())
                        .clicked()
                    {
                        self.jump = true;
                        ui.ctx().request_repaint();
                    }
                });
            }
        }
    }
}

fn user(ui: &mut Ui, t: Theme, prompt: &str) {
    let narrow = ui.available_width() < 500.;
    ui.add_space(if narrow { 0. } else { 10. });
    let width = (ui.available_width() * 0.84 - 36.).max(1.);
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        Frame::new()
            .fill(t.accent)
            .corner_radius(CornerRadius {
                nw: 24,
                ne: 24,
                sw: 24,
                se: 6,
            })
            .inner_margin(Margin::symmetric(18, 12))
            .show(ui, |ui| {
                ui.set_max_width(width);
                ui.add(
                    Label::new(
                        RichText::new(prompt)
                            .size(16.)
                            .line_height(Some(24.))
                            .color(t.on_accent),
                    )
                    .wrap()
                    .halign(Align::Min)
                    .selectable(true),
                );
            });
    });
    ui.add_space(if narrow { 8. } else { 16. });
}

fn notice(ui: &mut Ui, color: Color32, glyph: &str, text: &str) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(glyph).size(19.).color(color));
        ui.add(
            Label::new(
                RichText::new(text)
                    .size(14.)
                    .line_height(Some(20.))
                    .color(color),
            )
            .wrap()
            .selectable(true),
        );
    });
}

fn copy(ui: &mut Ui, t: Theme, content: &str) {
    let id = ui.next_auto_id().with("copied");
    let now = ui.input(|i| i.time);
    let active = ui
        .data(|d| d.get_temp::<f64>(id))
        .is_some_and(|until| now < until);
    let (glyph, title) = if active {
        (icon::CHECK, "Copied")
    } else {
        (icon::COPY, "Copy")
    };
    if control(ui, t, glyph, title, Kind::Plain, vec2(102., 36.)).clicked() {
        ui.ctx().copy_text(content.to_owned());
        ui.data_mut(|d| d.insert_temp(id, now + 1.6));
        ui.ctx().request_repaint_after(Duration::from_millis(1610));
    }
}

impl Status {
    fn style(self, t: Theme) -> (&'static str, &'static str, Color32) {
        match self {
            Self::Pending => ("Running", icon::CIRCLE_DASHED, t.primary),
            Self::Succeeded => ("Succeeded", icon::CHECK, t.success),
            Self::Failed => ("Failed", icon::WARNING, t.error),
            Self::Refused => ("Refused", icon::MINUS_CIRCLE, t.error),
            Self::Skipped => ("Not executed", icon::MINUS_CIRCLE, t.muted),
            Self::Cached => ("Cached", icon::CLOCK, t.muted),
            Self::Timeout => ("Timed out", icon::WARNING, t.error),
            Self::Unverified => ("Unverified", icon::WARNING, t.error),
        }
    }
}

// Continuous segmented lists keep long tool runs scannable. Status gets its
// own slot so even very long file names cannot hide a failure or refusal.
fn activity(ui: &mut Ui, t: Theme, item: &mut Activity, first: bool, last: bool) {
    if first {
        ui.add_space(4.);
    }
    let width = ui.available_width();
    let compact = width < 360.;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, if compact { 68. } else { 48. }), Sense::click());
    let (status, glyph, tone) = item.status.style(t);
    let title = format!("{}   {}", item.label, item.target);
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Button,
            response.enabled(),
            item.open,
            format!("{title}, {status}"),
        )
    });
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if response.clicked() {
        item.open = !item.open;
    }
    let top = if first { 18 } else { 4 };
    let bottom = if last && !item.open { 18 } else { 4 };
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if response.hovered() || item.open {
            t.high
        } else {
            t.container
        };
        let shape = CornerRadius {
            nw: top,
            ne: top,
            sw: bottom,
            se: bottom,
        };
        let stroke = if response.has_focus() {
            Stroke::new(2_f32, t.primary)
        } else {
            Stroke::NONE
        };
        painter.rect(rect, shape, fill, stroke, StrokeKind::Inside);
        let y = rect.center().y;
        let title_y = if compact { y - 11. } else { y };
        let status_y = if compact { y + 12. } else { y };
        let status_x = if compact {
            rect.left() + 42.
        } else {
            rect.right() - 143.
        };
        let limit = if compact { width - 80. } else { width - 200. };
        let font = FontId::proportional(15.);
        let title = elide(painter, &title, font.clone(), limit.max(1.));
        painter.text(
            pos2(rect.left() + 22., title_y),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(19.),
            tone,
        );
        painter.text(
            pos2(rect.left() + 42., title_y),
            Align2::LEFT_CENTER,
            title,
            font,
            t.text,
        );
        painter.text(
            pos2(status_x, status_y),
            Align2::LEFT_CENTER,
            status,
            bold(13.),
            tone,
        );
        painter.text(
            pos2(rect.right() - 23., y),
            Align2::CENTER_CENTER,
            if item.open {
                icon::CARET_DOWN
            } else {
                icon::CARET_RIGHT
            },
            FontId::proportional(18.),
            t.muted,
        );
    }
    if item.open {
        let bottom = if last { 18 } else { 4 };
        Frame::new()
            .fill(t.container)
            .inner_margin(Margin::symmetric(16, 12))
            .corner_radius(CornerRadius {
                nw: 4,
                ne: 4,
                sw: bottom,
                se: bottom,
            })
            .show(ui, |ui| {
                ui.set_width((width - 32.).max(1.));
                if !item.target.is_empty() {
                    ui.add(
                        Label::new(RichText::new(&item.target).font(bold(14.)).color(t.text))
                            .wrap()
                            .selectable(true),
                    );
                }
                if let Some(receipt) = &item.receipt {
                    ui.label(
                        RichText::new(format!("Receipt {receipt}"))
                            .size(13.)
                            .color(t.muted),
                    );
                }
                if !item.output.is_empty() {
                    ui.add_space(6.);
                    ui.add(
                        Label::new(
                            RichText::new(&item.output)
                                .monospace()
                                .size(13.)
                                .line_height(Some(19.))
                                .color(t.text),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    copy(ui, t, &item.output);
                } else if item.status == Status::Pending {
                    ui.label(
                        RichText::new("Waiting for a result")
                            .size(14.)
                            .color(t.muted),
                    );
                } else {
                    ui.label(
                        RichText::new("No output was supplied.")
                            .size(14.)
                            .color(t.muted),
                    );
                }
            });
    }
    if last {
        ui.add_space(12.);
    }
}

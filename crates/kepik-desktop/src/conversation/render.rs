//! Material transcript. Reserve tonal containment for the prompt, code and
//! related tool calls. Keep the answer itself on the reading surface.
use super::{Activity, Conversation, Row, Status};
use crate::design::{bold, control, elide, symbol, Kind, Theme};
use crate::{emoji::label, tr};
use egui::{
    pos2, text::LayoutJob, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame,
    Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextFormat, Ui,
    WidgetInfo, WidgetType,
};
use egui_phosphor::regular as icon;
use std::time::Duration;

mod motion;
mod prose;
pub(super) use motion::Ink;

impl Conversation {
    pub fn show(&mut self, ui: &mut Ui, theme: &Theme) {
        let t = *theme;
        let animate = self.options.smooth && t.motion && self.running && !self.blocked();
        self.ink
            .advance(ui.input(|i| i.time), animate && self.streaming.is_some());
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
                                if !self.options.reasoning
                                    && matches!(self.rows[i], Row::Summary { .. })
                                {
                                    continue;
                                }
                                let first = i == 0 || !matches!(self.rows[i - 1], Row::Activity(_));
                                let last = !matches!(self.rows.get(i + 1), Some(Row::Activity(_)));
                                ui.push_id((&self.session, i), |ui| match &mut self.rows[i] {
                                    Row::User(s) => user(ui, t, s),
                                    Row::Assistant(s) if !s.is_empty() => {
                                        if self.streaming == Some(i) && animate {
                                            prose::live_answer(ui, t, s, &self.ink);
                                        } else {
                                            prose::answer(ui, t, s);
                                        }
                                        ui.add_space(10.);
                                    }
                                    Row::Assistant(_) => {}
                                    Row::Summary { text, open } => summary(ui, t, text, open),
                                    Row::Activity(item) => activity(ui, t, item, first, last),
                                    Row::Error(s) => notice(ui, t.error, icon::WARNING, s),
                                    Row::Note(s) => notice(ui, t.muted, icon::INFO, s),
                                });
                            }
                            if let Some(reason) = self.blocked_reason() {
                                notice(ui, t.error, icon::WARNING, reason);
                            } else if self.running {
                                motion::working(ui, t);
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
            let latest_width = ui
                .painter()
                .layout_no_wrap(tr("Latest").into(), bold(14.5), t.text)
                .size()
                .x
                + 64.;
            let rect = Rect::from_center_size(
                scroll.inner_rect.center_bottom() - vec2(0., 32.),
                vec2(latest_width.max(118.), 40.),
            );
            if scroll.inner_rect.contains_rect(rect) {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    if control(
                        ui,
                        t,
                        icon::ARROW_DOWN,
                        tr("Latest"),
                        Kind::Tonal,
                        rect.size(),
                    )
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

fn summary(ui: &mut Ui, t: Theme, text: &str, open: &mut bool) {
    let title = tr("Reasoning summary");
    let font = bold(14.);
    let width = (ui
        .painter()
        .layout_no_wrap(title.into(), font.clone(), t.muted)
        .size()
        .x
        + 76.)
        .min(ui.available_width());
    let (rect, response) = ui.allocate_exact_size(vec2(width, 40.), Sense::click());
    if response.clicked() {
        *open = !*open;
    }
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::Button, response.enabled(), *open, title));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    if response.hovered() || response.has_focus() {
        let stroke = if response.has_focus() {
            Stroke::new(2_f32, t.primary)
        } else {
            Stroke::NONE
        };
        p.rect(rect, 20, t.container, stroke, StrokeKind::Inside);
    }
    let y = rect.center().y;
    p.text(
        pos2(rect.left() + 18., y),
        Align2::CENTER_CENTER,
        icon::PATH,
        symbol(19.),
        t.primary,
    );
    let title = elide(p, title, font.clone(), (width - 69.).max(1.));
    p.text(
        pos2(rect.left() + 35., y),
        Align2::LEFT_CENTER,
        title,
        font,
        t.muted,
    );
    let caret = if *open {
        icon::CARET_DOWN
    } else {
        icon::CARET_RIGHT
    };
    p.text(
        pos2(rect.right() - 18., y),
        Align2::CENTER_CENTER,
        caret,
        symbol(16.),
        t.muted,
    );
    if *open {
        let body = Frame::new()
            .inner_margin(Margin {
                left: 24,
                right: 8,
                top: 4,
                bottom: 6,
            })
            .show(ui, |ui| {
                prose::answer(ui, t, text);
            });
        let rect = body.response.rect;
        ui.painter().vline(
            rect.left() + 9.,
            rect.y_range(),
            Stroke::new(2_f32, t.outline),
        );
        ui.add_space(6.);
    }
}

fn plain(ui: &mut Ui, text: &str, font_id: FontId, height: f32, color: Color32) {
    label(
        ui,
        LayoutJob::simple_format(
            text.to_owned(),
            TextFormat {
                font_id,
                color,
                line_height: Some(height),
                ..Default::default()
            },
        ),
    );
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
                plain(ui, prompt, FontId::proportional(16.), 24., t.on_accent);
            });
    });
    ui.add_space(if narrow { 8. } else { 16. });
}

fn notice(ui: &mut Ui, color: Color32, glyph: &str, text: &str) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(glyph).font(symbol(19.)).color(color));
        plain(ui, text, FontId::proportional(14.), 20., color);
    });
}

fn copy(ui: &mut Ui, t: Theme, content: &str) {
    let id = ui.next_auto_id().with("copied");
    let now = ui.input(|i| i.time);
    let active = ui
        .data(|d| d.get_temp::<f64>(id))
        .is_some_and(|until| now < until);
    let (glyph, title) = if active {
        (icon::CHECK, tr("Copied"))
    } else {
        (icon::COPY, tr("Copy"))
    };
    if control(ui, t, glyph, title, Kind::Plain, vec2(112., 36.)).clicked() {
        ui.ctx().copy_text(content.to_owned());
        ui.data_mut(|d| d.insert_temp(id, now + 1.6));
        ui.ctx().request_repaint_after(Duration::from_millis(1610));
    }
}

impl Status {
    fn style(self, t: Theme) -> (&'static str, &'static str, Color32) {
        match self {
            Self::Pending => (tr("Running"), icon::HOURGLASS_SIMPLE, t.primary),
            Self::Succeeded => (tr("Succeeded"), icon::CHECK, t.success),
            Self::Failed => (tr("Failed"), icon::WARNING, t.error),
            Self::Refused => (tr("Refused"), icon::MINUS_CIRCLE, t.error),
            Self::Skipped => (tr("Not executed"), icon::MINUS_CIRCLE, t.muted),
            Self::Cached => (tr("Cached"), icon::CLOCK, t.muted),
            Self::Timeout => (tr("Timed out"), icon::WARNING, t.error),
            Self::Unverified => (tr("Unverified"), icon::WARNING, t.error),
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
            symbol(19.),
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
            symbol(18.),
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
                    plain(ui, &item.target, bold(14.), 20., t.text);
                }
                if let Some(receipt) = &item.receipt {
                    ui.label(
                        RichText::new(format!("{} {receipt}", tr("Receipt")))
                            .size(13.)
                            .color(t.muted),
                    );
                }
                if !item.output.is_empty() {
                    ui.add_space(6.);
                    plain(ui, &item.output, FontId::monospace(13.), 19., t.text);
                    copy(ui, t, &item.output);
                } else if item.status == Status::Pending {
                    ui.label(
                        RichText::new(tr("Waiting for a result"))
                            .size(14.)
                            .color(t.muted),
                    );
                } else {
                    ui.label(
                        RichText::new(tr("No output was supplied."))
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

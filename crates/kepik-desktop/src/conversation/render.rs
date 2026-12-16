//! Material transcript. Reserve tonal containment for the prompt, code and
//! related tool calls. Keep the answer itself on the reading surface.
use super::{Activity, Conversation, Row, Status};
use crate::design::{
    bold, control, elide,
    motion::{chevron, Spring},
    symbol, Interaction, Kind, Theme,
};
use crate::{emoji::label, tr};
use egui::{
    pos2, text::LayoutJob, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame,
    Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, TextFormat, Ui, WidgetInfo,
    WidgetType,
};
use egui_phosphor::regular as icon;
use std::time::Duration;

mod motion;
mod prose;
pub(super) use motion::Ink;

impl Conversation {
    pub fn show(&mut self, ui: &mut Ui, theme: &Theme, can_branch: bool) -> Option<super::Branch> {
        let mut branch = None;
        let can_branch = can_branch && !self.running && !self.blocked();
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
                                let point = self.branch_points.get(&i).filter(|_| can_branch);
                                ui.push_id((&self.session, i), |ui| match &mut self.rows[i] {
                                    Row::User(s) => {
                                        let bubble = user(ui, t, s);
                                        if let Some(b) = actions(ui, t, bubble, s, true, point) {
                                            branch = Some(b);
                                        }
                                    }
                                    Row::Assistant(s) if !s.is_empty() => {
                                        let top = ui.cursor().top();
                                        if self.streaming == Some(i) && animate {
                                            prose::live_answer(ui, t, s, &self.ink);
                                        } else {
                                            prose::answer(ui, t, s);
                                        }
                                        let message = Rect::from_min_max(
                                            pos2(ui.max_rect().left(), top),
                                            pos2(ui.max_rect().right(), ui.cursor().top()),
                                        );
                                        if let Some(b) = actions(ui, t, message, s, false, point) {
                                            branch = Some(b);
                                        }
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
        branch
    }
}

// Reserve the same space at rest and on hover. The message and the
// buttons share a single hit region, including the small gap between them.
fn actions(
    ui: &mut Ui,
    t: Theme,
    message: Rect,
    text: &str,
    mine: bool,
    turn: Option<&String>,
) -> Option<super::Branch> {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
    let width = if turn.is_some() { 68. } else { 34. };
    let left = if mine {
        row.right() - width
    } else {
        row.left()
    };
    let bar = Rect::from_min_size(pos2(left, row.top()), vec2(width, row.height()));
    let bounds = message.union(bar);
    if !ui.is_rect_visible(bounds) {
        return None;
    }
    let hover = ui.rect_contains_pointer(bounds);
    let id = ui.id().with("message-actions");
    let now = ui.input(|i| i.time);
    let copied = ui
        .data(|d| d.get_temp::<f64>(id))
        .is_some_and(|until| now < until);
    let alpha = Spring::FastEffects.sample(ui.ctx(), id.with("hover"), hover, t.motion);
    for second in [false, true] {
        if second && turn.is_none() {
            break;
        }
        let (glyph, tip) = match (second, mine, copied) {
            (false, _, true) => (icon::CHECK, tr("Copied")),
            (false, _, false) => (icon::COPY, tr("Copy")),
            (true, true, _) => (
                icon::PENCIL_SIMPLE,
                tr("Edit message and remove later messages"),
            ),
            (true, false, _) => (icon::GIT_BRANCH, tr("Continue in a new branch")),
        };
        let r = Rect::from_min_size(
            bar.min + vec2(if second { 34. } else { 0. }, 0.),
            vec2(34., 34.),
        );
        let button = ui
            .interact(r, id.with(second), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, button.enabled(), tip));
        // Tab focus is the keyboard equivalent of hovering the message.
        let focus = button.has_focus();
        let opacity = if focus { 1. } else { alpha };
        if opacity > 0. {
            let hot = button.hovered() || focus;
            let p = ui.painter();
            action_background(p, &button, false, opacity, t);
            let ink = if hot || (!second && copied) {
                t.primary
            } else {
                t.muted
            };
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                glyph,
                symbol(18.),
                ink.gamma_multiply(opacity),
            );
        }
        if button.on_hover_text(tip).clicked() {
            if second {
                return Some(super::Branch {
                    turn: turn?.clone(),
                    draft: mine.then(|| text.to_owned()),
                });
            }
            ui.ctx().copy_text(text.to_owned());
            ui.data_mut(|d| d.insert_temp(id, now + 1.4));
            ui.ctx().request_repaint_after(Duration::from_millis(1410));
        }
    }
    None
}

fn action_background(
    p: &egui::Painter,
    button: &egui::Response,
    selected: bool,
    alpha: f32,
    t: Theme,
) {
    let state = Interaction::sample(button, t);
    let rect = button.rect.shrink(1.);
    let radius = CornerRadius::same((16. - 8. * state.press).round() as u8);
    if selected {
        p.rect_filled(rect, radius, t.high);
    }
    state.paint(p, rect, radius, t.primary.gamma_multiply(alpha), t.primary);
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
    let state = Interaction::sample(&response, t);
    state.paint(p, rect, 20.into(), t.primary, t.primary);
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
    let angle =
        Spring::FastSpatial.sample(ui.ctx(), response.id.with("disclosure"), *open, t.motion);
    chevron(p, pos2(rect.right() - 18., y), angle, t.muted);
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

fn user(ui: &mut Ui, t: Theme, prompt: &str) -> Rect {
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
            })
            .response
            .rect
    })
    .inner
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
    let compact = width < 420.;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, if compact { 68. } else { 48. }), Sense::click());
    let (status, glyph, tone) = item.status.style(t);
    let title = format!("{}   {}", item.label, item.target);
    if response.clicked() {
        item.open = !item.open;
    }
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Button,
            response.enabled(),
            item.open,
            format!("{title}, {status}"),
        )
    });
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let state = Interaction::sample(&response, t);
        // The layout and the receipt follow the click immediately. Only the
        // surface and the affordance settle, even for long, scrollable output.
        let angle = Spring::FastSpatial.sample(
            ui.ctx(),
            response.id.with("disclosure"),
            item.open,
            t.motion,
        );
        let fill =
            Spring::Effects.sample(ui.ctx(), response.id.with("surface"), item.open, t.motion);
        let shape = state.list_radius(first, last && !item.open);
        painter.rect_filled(rect, shape, t.container.lerp_to_gamma(t.high, fill));
        state.paint(painter, rect, shape, t.text, t.primary);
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
        chevron(painter, pos2(rect.right() - 23., y), angle, t.muted);
    }
    if item.open {
        let bottom = if last { 16 } else { 4 };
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

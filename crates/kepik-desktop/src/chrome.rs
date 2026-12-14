//! Native viewport commands with a single app-colored title strip.
use super::*;
use design::{bold, icon};
use egui_phosphor::regular as ic;

fn edge(bounds: Rect, point: Pos2) -> Option<(ResizeDirection, CursorIcon)> {
    use ResizeDirection::*;
    let x = if point.x < bounds.left() + 5. {
        -1
    } else if point.x > bounds.right() - 5. {
        1
    } else {
        0
    };
    let y = if point.y < bounds.top() + 5. {
        -1
    } else if point.y > bounds.bottom() - 5. {
        1
    } else {
        0
    };
    Some(match (x, y) {
        (-1, -1) => (NorthWest, CursorIcon::ResizeNwSe),
        (1, -1) => (NorthEast, CursorIcon::ResizeNeSw),
        (-1, 1) => (SouthWest, CursorIcon::ResizeNeSw),
        (1, 1) => (SouthEast, CursorIcon::ResizeNwSe),
        (0, -1) => (North, CursorIcon::ResizeVertical),
        (0, 1) => (South, CursorIcon::ResizeVertical),
        (-1, 0) => (West, CursorIcon::ResizeHorizontal),
        (1, 0) => (East, CursorIcon::ResizeHorizontal),
        _ => return None,
    })
}

pub fn progress(ctx: &Context, key: &str, show: bool, motion: bool) -> f32 {
    let id = Id::new(key);
    let duration = if key == "dialog-motion" { 0.16 } else { 0.24 };
    let value = ctx.animate_bool_with_time(id, show, if motion { duration } else { 0. });
    if !motion {
        return if show { 1. } else { 0. };
    }
    value * value * (3. - 2. * value)
}

impl Desktop {
    pub fn title_strip(&mut self, ctx: &Context, wide: bool) {
        let t = self.theme;
        let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let restore = ViewportCommand::Maximized(!max);
        let size = ctx.screen_rect();
        let resize = if max || self.panel.is_some() {
            None
        } else {
            ctx.input(|i| i.pointer.hover_pos())
                .and_then(|p| edge(size, p))
        };
        TopBottomPanel::top("title")
            .exact_height(48.)
            .show_separator_line(false)
            .frame(
                Frame::NONE
                    .fill(t.base)
                    .inner_margin(Margin::symmetric(10, 4)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    if !wide
                        && !self.editor.expanded
                        && (!self.sessions.is_empty() || !self.session.is_empty())
                    {
                        if icon(ui, t, ic::SIDEBAR, tr("Show conversations")).clicked() {
                            if size.width() >= 920. && !self.sessions.is_empty() {
                                self.prefs.compact = false;
                                self.save(ctx);
                            } else {
                                self.panel = Some(Panel::History);
                            }
                        }
                        if !self.session.is_empty()
                            && icon(ui, t, ic::NOTE_PENCIL, tr("New conversation")).clicked()
                        {
                            self.fresh();
                        }
                    }
                    let folder = self.project_name();
                    let available = ui.available_width()
                        - self.updates.width()
                        - if wide { 207. } else { 253. };
                    let label = if available < 146. {
                        ""
                    } else if self.conversation.is_empty() {
                        tr("Open folder")
                    } else {
                        folder
                    };
                    let natural = ui
                        .painter()
                        .layout_no_wrap(label.to_string(), FontId::proportional(15.), t.text)
                        .size()
                        .x;
                    let width = if label.is_empty() {
                        40.
                    } else {
                        (natural + 58.).min(available - 20.).min(300.)
                    };
                    if design::control(
                        ui,
                        t,
                        ic::FOLDER_OPEN,
                        label,
                        design::Kind::Plain,
                        vec2(width, 40.),
                    )
                    .on_hover_text(format!(
                        "{}   {}\n{}",
                        tr("Open folder"),
                        self.prefs.keys.label(keys::Action::Open),
                        self.project.display()
                    ))
                    .clicked()
                    {
                        self.change_project(ctx);
                    }
                    let drag_w = (ui.available_width()
                        - self.updates.width()
                        - if wide { 176. } else { 219. })
                    .max(8.);
                    let (rect, drag) =
                        ui.allocate_exact_size(vec2(drag_w, 40.), Sense::click_and_drag());
                    if resize.is_none() {
                        if drag.double_clicked() {
                            ctx.send_viewport_cmd(restore.clone());
                        } else if drag.drag_started_by(PointerButton::Primary) {
                            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                        }
                    }
                    if rect.contains_rect(Rect::from_center_size(
                        pos2(size.center().x, rect.center().y),
                        vec2(134., 38.),
                    )) {
                        let title = if self.offline {
                            tr("Disconnected")
                        } else if !self.online {
                            tr("Connecting")
                        } else {
                            self.sessions
                                .iter()
                                .find(|session| session["session_id"] == self.session)
                                .and_then(|session| session["title"].as_str())
                                .unwrap_or(if wide { "" } else { "Kepik" })
                        };
                        let room =
                            (size.center().x - rect.left()).min(rect.right() - size.center().x);
                        let title = design::elide(
                            ui.painter(),
                            title,
                            bold(15.),
                            (2. * room - 20.).min(480.),
                        );
                        ui.painter().text(
                            pos2(size.center().x, rect.center().y),
                            Align2::CENTER_CENTER,
                            title,
                            bold(15.),
                            t.muted,
                        );
                    }
                    self.updates.badge(ui, t);
                    if icon(
                        ui,
                        t,
                        ic::QUESTION,
                        &format!("{}   F1", tr("Keyboard shortcuts")),
                    )
                    .clicked()
                    {
                        self.sheet = Default::default();
                        self.panel = Some(Panel::Help);
                    }
                    if !wide && icon(ui, t, ic::GEAR, tr("Settings")).clicked() {
                        self.panel = Some(Panel::Settings);
                    }
                    for (idx, tip, cmd) in [
                        (0, tr("Minimize"), ViewportCommand::Minimized(true)),
                        (1, if max { tr("Restore") } else { tr("Maximize") }, restore),
                        (2, tr("Close"), ViewportCommand::Close),
                    ] {
                        let (r, response) = ui.allocate_exact_size(vec2(40., 40.), Sense::click());
                        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tip));
                        let p = ui.painter();
                        let hot = response.hovered() || response.has_focus();
                        let red = idx == 2 && hot;
                        if hot {
                            p.rect_filled(
                                r,
                                13,
                                if red {
                                    Color32::from_rgb(181, 32, 55)
                                } else {
                                    t.high
                                },
                            );
                        }
                        let line = Stroke::new(1.3_f32, if red { Color32::WHITE } else { t.text });
                        let sq = Rect::from_center_size(r.center(), Vec2::splat(11.));
                        let outline = |b| p.rect_stroke(b, 1, line, StrokeKind::Inside);
                        match idx {
                            0 => {
                                p.hline(sq.x_range(), sq.center().y, line);
                            }
                            1 if max => {
                                outline(sq.translate(vec2(2., -2.)));
                                p.rect_filled(sq, 1, if hot { t.high } else { t.base });
                                outline(sq);
                            }
                            1 => {
                                outline(sq);
                            }
                            _ => {
                                p.line_segment([sq.left_top(), sq.right_bottom()], line);
                                p.line_segment([sq.left_bottom(), sq.right_top()], line);
                            }
                        }
                        if response.on_hover_text(tip).clicked() && resize.is_none() {
                            ctx.send_viewport_cmd(cmd);
                        }
                    }
                });
            });
        if let Some((dir, cursor)) = resize {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    }

    pub fn drawer(&mut self, ctx: &Context, wide: bool) {
        let t = self.theme;
        let k = progress(ctx, "drawer-motion", wide, t.motion);
        if k <= 0.001 {
            return;
        }
        let width = 264. * k;
        SidePanel::left("drawer")
            .resizable(false)
            .exact_width(width)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(t.base))
            .show(ctx, |ui| {
                let bounds = ui.max_rect();
                let inner = Rect::from_min_max(
                    pos2(bounds.right() - 248., bounds.top() + 10.),
                    bounds.right_bottom() - vec2(16., 16.),
                );
                ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                    ui.set_clip_rect(bounds);
                    ui.set_opacity(k);
                    if !wide {
                        ui.disable();
                    }
                    self.sidebar(ui)
                });
            });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edges_leave_the_middle_for_dragging() {
        let r = Rect::from_min_size(Pos2::ZERO, vec2(800., 600.));
        assert!(edge(r, r.center()).is_none());
        assert_eq!(
            edge(r, pos2(799., 599.)).unwrap().0,
            ResizeDirection::SouthEast
        );
        assert_eq!(edge(r, pos2(2., 350.)).unwrap().0, ResizeDirection::West);
    }
}

//! Native viewport commands with a single app-colored title strip.
use super::*;
use design::{bold, icon, motion::Spring};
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

pub(super) struct Reveal {
    pub position: f32,
    pub opacity: f32,
}

pub(super) fn reveal(ctx: &Context, key: &str, show: bool, motion: bool) -> Reveal {
    let id = Id::new(key);
    // Let incoming surfaces settle into place. A dismissed surface should
    // leave quickly, without a second bounce back into view.
    let travel = if show {
        Spring::Spatial
    } else {
        Spring::FastEffects
    };
    let fade = if show {
        Spring::Effects
    } else {
        Spring::FastEffects
    };
    Reveal {
        position: travel.sample(ctx, id.with("position"), show, motion),
        opacity: fade.sample(ctx, id.with("opacity"), show, motion),
    }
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
                    let welcome = self.conversation.is_empty();
                    let label = if welcome { tr("Open folder") } else { folder };
                    let natural = ui
                        .painter()
                        .layout_no_wrap(label.to_string(), FontId::proportional(15.), t.text)
                        .size()
                        .x;
                    let tip = format!(
                        "{}   {}\n{}",
                        tr("Open folder"),
                        self.prefs.keys.label(keys::Action::Open),
                        self.project.display()
                    );
                    // The title strip already reserves space for dragging. Use
                    // the remaining width for the localized action, or show
                    // its named icon when only a partial label would fit.
                    let width = (natural + 58.).min(available).min(300.);
                    let open = if label.is_empty()
                        || available < 146.
                        || (welcome && width < natural + 48.)
                    {
                        icon(ui, t, ic::FOLDER_OPEN, &tip)
                    } else {
                        design::control(
                            ui,
                            t,
                            ic::FOLDER_OPEN,
                            label,
                            design::Kind::Plain,
                            vec2(width, 40.),
                        )
                        .on_hover_text(tip)
                    };
                    if open.clicked() {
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

    pub fn drawer(&mut self, ctx: &Context, wide: bool) -> f32 {
        let t = self.theme;
        let slide = reveal(ctx, "drawer-motion", wide, t.motion);
        // Avoid rewrapping the whole transcript for a few pixels of overshoot.
        let k = slide.position.clamp(0., 1.);
        if k <= 0.001 {
            return 0.;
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
                // A fixed-width child slides behind the clip without enlarging
                // the parent's measured width or resizing the contents.
                let mut child = ui.new_child(UiBuilder::new().max_rect(inner));
                child.set_clip_rect(bounds);
                if !wide {
                    child.disable();
                }
                child.set_opacity(slide.opacity);
                self.sidebar(&mut child);
            });
        k
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reveal_separates_fade_from_travel_and_dismisses_quickly() {
        let ctx = Context::default();
        let frame = |time, open, enabled| {
            let mut result = None;
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    result = Some(reveal(ctx, "drawer-motion", open, enabled));
                },
            );
            result.unwrap()
        };
        assert_eq!(frame(0., false, true).position, 0.);
        frame(1., true, true);
        let opening = frame(1.08, true, true);
        assert!(0.3 < opening.position && opening.position < opening.opacity);
        assert!(opening.opacity < 1.);
        let closing = frame(1.08, false, true);
        assert!((closing.position - opening.position).abs() < 1e-5);
        assert!(frame(1.19, false, true).opacity < 0.02);
        let instant = frame(1.2, true, false);
        assert_eq!((instant.position, instant.opacity), (1., 1.));
    }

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

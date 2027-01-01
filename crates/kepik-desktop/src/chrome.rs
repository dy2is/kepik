//! Native viewport commands with a single app-colored title strip.
use super::*;
use crate::design::icons as ic;
use design::{icon, type_scale};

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

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
pub(crate) fn edge_cursor(bounds: Rect, point: Pos2) -> Option<CursorIcon> {
    edge(bounds, point).map(|(_, icon)| icon)
}

pub(super) struct Reveal {
    pub position: f32,
    pub opacity: f32,
}

pub(super) fn reveal(ctx: &Context, key: &str, show: bool, motion: bool) -> Reveal {
    let presence = design::motion::Presence::sample(
        ctx,
        Id::new(key),
        show,
        motion,
        design::motion::PresenceSpec::STANDARD,
    );
    Reveal {
        position: presence.spatial,
        opacity: presence.effects,
    }
}

// The rail's search icon and the list's shortcut occupy the same space.
// Fade through when resizing or toggling the drawer, including mid-reversal.
fn navigation_opacity(list: f32) -> (f32, f32) {
    ((1. - 2. * list).max(0.), (2. * list - 1.).max(0.))
}

impl Desktop {
    fn title_search(&mut self, ui: &mut Ui, back: bool, show_label: bool) {
        let t = self.theme;
        if back {
            let name = tr("Back to results");
            let action = if show_label {
                let font = type_scale::emphasized(type_scale::label_large());
                let width = ui
                    .painter()
                    .layout_no_wrap(name.into(), font, t.text)
                    .size()
                    .x
                    + 59.;
                design::control(
                    ui,
                    t,
                    ic::ARROW_LEFT,
                    name,
                    design::Kind::Soft,
                    vec2(width.min(284.), 40.),
                )
                .on_hover_text(name)
            } else {
                icon(ui, t, ic::ARROW_LEFT, name)
            };
            if action.clicked() {
                self.return_to_results();
            }
        } else if show_label {
            self.search_button(ui, vec2(324., 40.));
        } else {
            let label = format!(
                "{}   {}",
                tr("Search conversations"),
                self.prefs.keys.label(keys::Action::History)
            );
            if icon(ui, t, ic::SEARCH, &label).clicked() {
                self.open_library();
            }
        }
    }

    pub fn title_strip(&mut self, ctx: &Context, wide: bool) {
        let t = self.theme;
        let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let restore = ViewportCommand::Maximized(!max);
        let size = ctx.screen_rect();
        let rail = self.rail_visible(ctx);
        let compact = size.width() < 600.;
        let resize = if max || self.panel.is_some() {
            None
        } else {
            ctx.input(|i| i.pointer.hover_pos())
                .and_then(|p| edge(size, p))
        };
        TopBottomPanel::top("title")
            .exact_height(if compact { 52. } else { 60. })
            .show_separator_line(false)
            .frame(
                Frame::NONE
                    .fill(t.base)
                    .inner_margin(Margin::symmetric(if compact { 8 } else { 16 }, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    let collapsible =
                        size.width() >= 840. && self.library.has_history() && !self.editor.expanded;
                    if collapsible {
                        let (glyph, name) = if wide {
                            (ic::SIDEBAR, tr("Collapse sidebar"))
                        } else {
                            (ic::MENU, tr("Show conversations"))
                        };
                        if icon(ui, t, glyph, name).clicked() {
                            self.prefs.compact = wide;
                            self.save(ctx);
                        }
                        ui.add_space(6.);
                    }
                    let leading_brand = size.width() >= 840.;
                    let brand = || {
                        RichText::new("Kepik")
                            .font(type_scale::emphasized(type_scale::headline_small()))
                            .color(t.text)
                    };
                    if leading_brand {
                        ui.label(brand());
                        if !rail || self.can_return_to_results() {
                            ui.add_space(16.);
                        }
                    }
                    let back = self.can_return_to_results();
                    if !rail || back {
                        self.title_search(ui, back, size.width() >= 840.);
                    }
                    if !rail {
                        // Keep the title and controls still as the first letter
                        // changes a blank conversation into an unsent draft.
                        if ui
                            .add_enabled_ui(self.can_start_conversation(), |ui| {
                                icon(ui, t, ic::NOTE_PENCIL, tr("New conversation"))
                            })
                            .inner
                            .clicked()
                        {
                            self.new_conversation(ctx);
                        }
                        ui.add_space(4.);
                    }
                    let right = (3 + usize::from(!compact) + usize::from(!rail)) as f32 * 43.
                        + self.updates.width();
                    if !leading_brand
                        && ui.available_width() - right > if compact { 206. } else { 118. }
                    {
                        ui.label(brand());
                    }
                    let drag_w = (ui.available_width() - right).max(4.);
                    let (rect, drag) =
                        ui.allocate_exact_size(vec2(drag_w, 40.), Sense::click_and_drag());
                    if resize.is_none() {
                        if drag.double_clicked() {
                            ctx.send_viewport_cmd(restore.clone());
                        } else if drag.drag_started_by(PointerButton::Primary) {
                            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                        }
                    }
                    if rect.width() > 24. {
                        // On a narrow window the folder control may shrink to
                        // its symbol. Keep the active grant visible by name.
                        let show_folder = compact
                            && self.explicit_project().is_some()
                            && self.online
                            && self.scope.pending.is_none();
                        let title = if show_opening(ctx, self.scope.pending.is_some()) {
                            if self.changing_admin() {
                                tr("Changing Windows permissions…")
                            } else {
                                tr("Opening conversation…")
                            }
                        } else if self.offline {
                            tr("Disconnected")
                        } else if !self.online {
                            tr("Connecting…")
                        } else if show_folder {
                            self.project_name()
                        } else {
                            self.library
                                .title(&self.session)
                                .or_else(|| {
                                    self.sessions
                                        .iter()
                                        .find(|item| item["session_id"] == self.session)
                                        .and_then(|item| item["title"].as_str())
                                })
                                .unwrap_or("")
                        };
                        let centered = size.center().x
                            + if wide && rail {
                                expanded_width(size.width()) * 0.5
                            } else {
                                0.
                            };
                        let midpoint = if rect.width() < 220. {
                            rect.center().x
                        } else {
                            centered.clamp(rect.left() + 106., rect.right() - 106.)
                        };
                        let room = (midpoint - rect.left()).min(rect.right() - midpoint);
                        let font = if compact {
                            type_scale::label_large()
                        } else {
                            type_scale::title_small()
                        };
                        let span = (2. * room - if compact { 6. } else { 20. }).min(520.);
                        let displayed = if show_folder {
                            workspace::middle_elide(ui.painter(), title, font.clone(), span)
                        } else {
                            design::elide(ui.painter(), title, font.clone(), span)
                        };
                        if !title.is_empty() {
                            let hint = if let Some(path) =
                                self.project.as_deref().filter(|_| show_folder)
                            {
                                format!("{} · {}", tr("Working in"), scope::display_path(path))
                            } else {
                                title.to_owned()
                            };
                            drag.widget_info(|| {
                                WidgetInfo::labeled(WidgetType::Label, true, &hint)
                            });
                            if show_folder || displayed != title {
                                drag.on_hover_text(hint);
                            }
                        }
                        ui.painter().text(
                            pos2(midpoint, rect.center().y),
                            Align2::CENTER_CENTER,
                            displayed,
                            font,
                            if show_folder { t.primary } else { t.muted },
                        );
                    }
                    self.updates.badge(ui, t);
                    if !compact
                        && icon(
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
                    if !rail && icon(ui, t, ic::GEAR, tr("Settings")).clicked() {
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
                                design::shape::MEDIUM,
                                if red { t.error } else { t.high },
                            );
                        }
                        let line = Stroke::new(1.3_f32, if red { t.on_error } else { t.text });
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

    fn rail_visible(&self, ctx: &Context) -> bool {
        ctx.screen_rect().width() >= 600. && self.library.has_history() && !self.editor.expanded
    }

    pub fn drawer(&mut self, ctx: &Context, wide: bool) -> bool {
        let t = self.theme;
        let rail = self.rail_visible(ctx);
        let presence = reveal(ctx, "navigation-present", rail, t.motion);
        let slide = reveal(ctx, "drawer-motion", wide, t.motion);
        let k = slide.position.clamp(0., 1.);
        let visible = presence.position.clamp(0., 1.);
        let screen_width = ctx.screen_rect().width();
        if !rail && (visible <= 0.001 || screen_width < 600.) {
            return false;
        }
        // Measure the transcript at a stable width, including the first frame
        // of entry. Slide the navigation inside its own clip. On collapse keep
        // room for the outgoing list until the rail takes over.
        let (icons, list) = navigation_opacity(slide.opacity);
        let expanded = expanded_width(screen_width);
        let width = if wide || (list > 0. && screen_width >= 840.) {
            expanded
        } else {
            80.
        };
        let reveal_width = (lerp(80. ..=expanded, k) * visible).min(width);
        SidePanel::left("drawer")
            .resizable(false)
            .exact_width(width)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(t.base))
            .show(ctx, |ui| {
                if reveal_width <= 0. {
                    return;
                }
                let mut bounds = ui.max_rect();
                bounds.max.x = bounds.left() + reveal_width;
                let mut pane = |w: f32, padding: f32, alpha: f32, draw_list: bool| {
                    if alpha <= 0.001 {
                        return;
                    }
                    let inner = Rect::from_min_max(
                        pos2(bounds.right() - w + padding, bounds.top() + 8.),
                        bounds.right_bottom() - vec2(padding, 16.),
                    );
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("navigation", draw_list))
                            .max_rect(inner),
                    );
                    child.set_clip_rect(ui.clip_rect().intersect(bounds));
                    if !rail || draw_list != wide || alpha < 0.7 {
                        child.disable();
                    }
                    child.set_opacity(alpha * presence.opacity);
                    if draw_list {
                        self.sidebar(&mut child);
                    } else {
                        self.navigation_rail(&mut child);
                    }
                };
                pane(80., 12., icons, false);
                pane(expanded, 16., list, true);
            });
        true
    }
}

// Keep the previous title during quick local handoffs. Work starts at once.
fn show_opening(ctx: &Context, pending: bool) -> bool {
    let id = Id::new("scope-progress");
    let now = ctx.input(|i| i.time);
    if !pending {
        ctx.data_mut(|d| d.remove::<f64>(id));
        return false;
    }
    let start = ctx.data_mut(|d| *d.get_temp_mut_or(id, now));
    let wait = 0.18 - (now - start);
    if wait <= 0. {
        return true;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
    false
}

// One navigation surface combines actions and recent conversations.
// Reserve a readable editor width at the narrow end of the expanded range.
fn expanded_width(width: f32) -> f32 {
    let standard = if width >= 1200. { 412_f32 } else { 360_f32 };
    standard.min((width - 516.).max(288.))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resizing_navigation_never_overprints_the_search_shortcut() {
        assert_eq!(navigation_opacity(0.), (1., 0.));
        assert_eq!(navigation_opacity(1.), (0., 1.));
        for i in 0..=100 {
            let (rail, list) = navigation_opacity(i as f32 / 100.);
            assert!(rail == 0. || list == 0.);
            assert!((0. ..=1.).contains(&rail) && (0. ..=1.).contains(&list));
        }
    }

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

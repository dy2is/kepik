use super::*;
use design::{bold, control, icon, icon_button, motion::Spring, Interaction, Kind};
use egui_phosphor::regular as ic;

fn area(ui: &mut Ui, name: &str, r: Rect, add: impl FnOnce(&mut Ui)) {
    ui.scope_builder(
        UiBuilder::new()
            .id_salt(name)
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
        |child| {
            child.set_clip_rect(r.intersect(child.clip_rect()));
            add(child);
        },
    );
}

fn paint_history_selection(
    response: &Response,
    rect: Rect,
    painter: &Painter,
    t: Theme,
    selected: bool,
) {
    let state = Interaction::sample(response, t);
    let fill = Spring::FastEffects.sample(
        &response.ctx,
        response.id.with("selection"),
        selected,
        t.motion,
    );
    let shape = Spring::FastSpatial.sample(
        &response.ctx,
        response.id.with("marker"),
        selected,
        t.motion,
    );
    let radius = CornerRadius::same((22. - 7. * shape - 5. * state.press).round() as u8);
    if fill > 0. {
        painter.rect_filled(rect, radius, t.accent.gamma_multiply(fill));
    }
    let ink = if selected { t.on_accent } else { t.primary };
    state.paint(painter, rect, radius, ink, ink);
    if selected {
        let marker = Rect::from_center_size(
            rect.left_center() + vec2(9., 0.),
            vec2(4., lerp(6.0..=rect.height() * 0.52, shape)),
        );
        painter.rect_filled(marker, 2, t.tint);
    }
}

/// Move the same editor between the welcome illustration and the reading
/// column. Resizing, large pastes and notices must still take effect at once.
fn dock_position(ctx: &Context, welcome: bool, enabled: bool, start: Vec2, end: Vec2) -> Vec2 {
    let k = Spring::Spatial.sample(ctx, Id::new("composer-dock"), !welcome, enabled);
    lerp(start..=end, k.clamp(0., 1.))
}

impl Desktop {
    pub fn sidebar(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let outer = ui.max_rect();
        ui.horizontal(|ui| {
            ui.add_space(5.);
            ui.label(RichText::new("Kepik").font(bold(29.)).color(t.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon(ui, t, ic::SIDEBAR, tr("Collapse sidebar")).clicked() {
                    self.prefs.compact = true;
                    self.save(ui.ctx());
                }
            });
        });
        ui.add_space(14.);
        ui.add_enabled_ui(!self.locked() && !self.session.is_empty(), |ui| {
            if control(
                ui,
                t,
                ic::NOTE_PENCIL,
                tr("New conversation"),
                Kind::Tonal,
                vec2(ui.available_width(), 54.),
            )
            .on_hover_text(self.prefs.keys.label(keys::Action::New))
            .clicked()
            {
                self.fresh();
            }
        });
        ui.add_space(14.);
        if self.sessions.len() > 4 || !self.filter.is_empty() {
            self.search(ui);
            ui.add_space(12.);
        }
        let (top, bottom) = (ui.cursor().min.y, outer.bottom());
        let history =
            Rect::from_min_max(pos2(outer.left(), top), pos2(outer.right(), bottom - 75.));
        area(ui, "history", history, |ui| {
            self.history(ui, history.height())
        });
        area(
            ui,
            "preferences",
            Rect::from_min_max(pos2(outer.left(), bottom - 52.), outer.max),
            |ui| {
                if control(
                    ui,
                    t,
                    ic::GEAR,
                    tr("Settings"),
                    Kind::Plain,
                    vec2(ui.available_width(), 48.),
                )
                .on_hover_text(self.prefs.keys.label(keys::Action::Settings))
                .clicked()
                {
                    self.panel = Some(Panel::Settings);
                }
            },
        );
    }
    pub fn search(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let field = Frame::NONE
            .fill(t.surface)
            .corner_radius(22)
            .inner_margin(Margin::symmetric(13, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(ic::MAGNIFYING_GLASS)
                            .font(design::symbol(19.))
                            .color(t.muted),
                    );
                    let width = ui.available_width();
                    let font = FontId::proportional(14.);
                    let title = tr("Search conversations");
                    let label = ui
                        .painter()
                        .layout_no_wrap(title.into(), font.clone(), t.muted);
                    let hint = if label.size().x + 12. > width {
                        tr("Search")
                    } else {
                        title
                    };
                    ui.add(
                        TextEdit::singleline(&mut self.filter)
                            .frame(false)
                            .vertical_align(Align::Center)
                            .hint_text(RichText::new(hint).font(font.clone()).color(t.muted))
                            .font(font)
                            .desired_width(width),
                    )
                    .on_hover_text(title)
                })
                .inner
            });
        if field.inner.has_focus() {
            ui.painter().rect_stroke(
                field.response.rect,
                22,
                Stroke::new(2.0_f32, t.primary),
                StrokeKind::Inside,
            );
        }
    }
    pub fn history(&mut self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        let q = self.filter.trim().to_lowercase();
        let mut selected = None;
        ScrollArea::vertical()
            .max_height(h.max(40.))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let mut shown = 0;
                for v in &self.sessions {
                    let Some(sid) = v["session_id"].as_str() else {
                        continue;
                    };
                    let title = v["title"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty() && *s != sid)
                        .unwrap_or(tr("Untitled conversation"));
                    if !title.to_lowercase().contains(&q) {
                        continue;
                    }
                    let model = v["model"].as_str().unwrap_or("");
                    shown += 1;
                    ui.push_id(sid, |ui| {
                        ui.add_enabled_ui(!self.locked(), |ui| {
                            let active = sid == self.session;
                            let width = ui.available_width();
                            // Keep wrapping and row positions stable when selection moves.
                            let ink = if active { t.on_accent } else { t.muted };
                            let mut job = egui::text::LayoutJob::simple(
                                title.to_owned(),
                                FontId::proportional(15.),
                                ink,
                                width - 36.,
                            );
                            job.wrap.max_rows = 2;
                            let galley = ui.painter().layout_job(job);
                            let height = (galley.size().y + 16.).max(42.);
                            let (rect, response) =
                                ui.allocate_exact_size(vec2(width, height), Sense::click());
                            response.widget_info(|| {
                                WidgetInfo::selected(
                                    WidgetType::Button,
                                    response.enabled(),
                                    active,
                                    title,
                                )
                            });
                            let p = ui.painter();
                            if ui.is_rect_visible(rect) {
                                paint_history_selection(&response, rect, p, t, active);
                            }
                            p.galley(
                                rect.left_center() + vec2(18., -galley.size().y / 2.),
                                galley,
                                ink,
                            );
                            if response
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(format!("{title}\n{model}"))
                                .clicked()
                            {
                                selected = Some(sid.to_string());
                            }
                        });
                    });
                }
                if shown == 0 {
                    ui.add_space(6.);
                    Frame::NONE
                        .inner_margin(Margin::symmetric(8, 0))
                        .show(ui, |ui| {
                            let msg = if !self.online {
                                tr("Waiting for Kepik")
                            } else if q.is_empty() {
                                tr("No saved conversations in this folder.")
                            } else {
                                tr("No conversations match.")
                            };
                            ui.label(RichText::new(msg).size(14.).color(t.muted));
                        });
                }
            });
        if let Some(id) = selected {
            if id.is_empty() {
                self.blank();
            } else {
                self.attach(&id);
            }
        }
    }
    pub fn workspace(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let rect = ui.max_rect();
        let w = rect.width();
        let narrow = w < 605.;
        let expanded = self.editor.expanded;
        let welcome = !expanded && self.conversation.is_empty();
        let top = rect.top();
        let cw = if expanded {
            w - 10.
        } else {
            (w - 10.).min(760.)
        };
        let cx = rect.center().x;
        let error_h = if self.error.is_empty() { 0. } else { 56. };
        let bottom = rect.bottom() - error_h;
        let docked_h = self
            .editor
            .height(bottom - top, false, narrow, self.draft.is_empty());
        let banner_h = if narrow { 124. } else { 178. };
        let welcome_h = self
            .editor
            .height(bottom - top, true, narrow, self.draft.is_empty());
        let start = top + banner_h + ((bottom - top - banner_h - welcome_h - 35.) * 0.42).max(0.);
        // Move top and height together so the action row never jumps up on
        // the first frame after sending. Keep the editor at its full width.
        let dock = dock_position(
            ui.ctx(),
            self.conversation.is_empty(),
            t.motion && !expanded && error_h == 0.,
            vec2(start, welcome_h),
            vec2(bottom - docked_h - 6., docked_h),
        );
        let edit_h = dock.y;
        let edit_y = if expanded {
            top + 6.
        } else if welcome {
            let y = dock.x;
            let banner = Rect::from_min_size(pos2(cx - cw * 0.5, y - banner_h), vec2(cw, banner_h));
            illustration::landscape(ui, banner, t);
            let name = self.project_name();
            let font = bold(if narrow { 35. } else { 56. });
            let max_title = cw * 0.60;
            let name = design::elide(ui.painter(), name, font.clone(), max_title);
            let x = banner.left() + if narrow { 12. } else { 19. };
            ui.painter().text(
                pos2(x, banner.bottom() - if narrow { 95. } else { 131. }),
                Align2::LEFT_CENTER,
                tr("Working in"),
                bold(15.),
                t.muted,
            );
            ui.painter().text(
                pos2(x, banner.bottom() - if narrow { 63. } else { 89. }),
                Align2::LEFT_CENTER,
                name,
                font,
                t.primary,
            );
            y
        } else {
            let y = dock.x;
            let history = Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), y - 8.));
            area(ui, "transcript", history, |ui| {
                let available = self.online && !self.locked() && self.panel.is_none();
                if let Some(action) = self.conversation.show(ui, &t, available) {
                    self.branch(action);
                }
            });
            y
        };
        let edit = Rect::from_min_size(pos2(cx - cw / 2., edit_y), vec2(cw, edit_h));
        self.composer(ui, edit);
        if self.prefs.show_path && welcome && edit.bottom() + 30. < bottom {
            let path = design::elide(
                ui.painter(),
                &self.project.display().to_string(),
                FontId::proportional(13.),
                cw - 42.,
            );
            ui.painter().text(
                pos2(edit.left() + 20., edit.bottom() + 22.),
                Align2::LEFT_CENTER,
                path,
                FontId::proportional(13.),
                t.muted,
            );
        }
        if !self.error.is_empty() {
            let bounds = Rect::from_min_max(
                pos2(edit.left(), bottom + 3.),
                pos2(edit.right(), rect.bottom()),
            );
            area(ui, "notice", bounds, |ui| {
                ui.horizontal_centered(|ui| {
                    let action = if self.offline {
                        tr("Reconnect")
                    } else {
                        tr("Dismiss")
                    };
                    let button_w = ui
                        .painter()
                        .layout_no_wrap(action.into(), bold(14.), t.text)
                        .size()
                        .x
                        .ceil()
                        + 38.;
                    let width = (cw - button_w - 16.).max(1.);
                    let mut job = egui::text::LayoutJob::simple(
                        self.error.chars().take(360).collect(),
                        FontId::proportional(14.),
                        t.error,
                        width,
                    );
                    job.wrap.max_rows = 2;
                    let text = ui.painter().layout_job(job);
                    let (rect, message) =
                        ui.allocate_exact_size(vec2(width, text.size().y), Sense::hover());
                    message
                        .widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &self.error));
                    message.on_hover_text(&self.error);
                    ui.painter().galley(rect.min, text, t.error);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if control(ui, t, "", action, Kind::Soft, vec2(button_w, 38.)).clicked() {
                            if self.offline {
                                self.bridge = Bridge::start(self.project.clone(), ui.ctx().clone());
                                self.offline = false;
                            }
                            self.error.clear();
                        }
                    });
                });
            });
        }
    }

    fn composer(&mut self, ui: &mut Ui, r: Rect) {
        let t = self.theme;
        let busy = self.conversation.busy();
        let id = Id::new(("prompt", &self.session));
        let focused = ui.memory(|m| m.has_focus(id));
        let active = (focused || self.focus) && self.panel.is_none();
        let color = Spring::FastEffects.sample(ui.ctx(), id.with("focus-color"), active, t.motion);
        let lift = Spring::FastSpatial.sample(ui.ctx(), id.with("focus-shape"), active, t.motion);
        let radius = (30. - 8. * lift).round() as u8;
        let stroke = Stroke::new(1. + color, t.outline.lerp_to_gamma(t.primary, color));
        ui.painter()
            .rect_filled(r.translate(vec2(0., 2. + lift * 2.)), radius, t.high);
        ui.painter()
            .rect(r, radius, t.paper, stroke, StrokeKind::Inside);
        let keys = self.editor.bindings(self.prefs);
        let toggle = Rect::from_min_size(r.right_top() + vec2(-50., 8.), Vec2::splat(40.));
        let mut toggle_clicked = false;
        area(ui, "expand", toggle, |ui| {
            let (glyph, tip) = if self.editor.expanded {
                (
                    ic::ARROWS_IN_SIMPLE,
                    format!("{}   {}", tr("Collapse editor"), tr("Esc")),
                )
            } else {
                (
                    ic::ARROWS_OUT_SIMPLE,
                    format!(
                        "{}   {}",
                        tr("Expand editor"),
                        self.prefs.keys.label(keys::Action::Expand)
                    ),
                )
            };
            toggle_clicked = icon(ui, t, glyph, &tip).clicked();
        });
        let mut text = Rect::from_min_max(r.min + vec2(21., 15.), r.max - vec2(55., 61.));
        if self.editor.expanded && text.width() > 900. {
            text.set_width(900.);
            text.set_center(r.center() - vec2(0., 23.));
        }
        let mut send = false;
        area(ui, "input", text, |ui| {
            if focused && self.panel.is_none() && !busy && keys.consume_send(ui.ctx()) {
                send = true;
            }
            ui.add_enabled_ui(
                self.edit_draft.is_none() && self.submitting.is_none() && !self.send_on_attach,
                |ui| {
                    ScrollArea::vertical()
                        .max_height(text.height())
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let hint = if text.width() < 450. {
                                tr("Message…")
                            } else if busy {
                                tr("Write your next message…")
                            } else {
                                tr("Ask a question or describe a change…")
                            };
                            let response =
                                self.editor
                                    .edit(ui, id, &mut self.draft, keys.ctrl_enter, hint);
                            if self.focus && self.panel.is_none() {
                                response.request_focus();
                                self.focus = false;
                            }
                        });
                },
            );
        });
        let bottom = Rect::from_min_max(
            pos2(r.left() + 14., r.bottom() - 58.),
            r.max - vec2(10., 10.),
        );
        area(ui, "actions", bottom, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add_enabled_ui(
                    self.edit_draft.is_none() && !self.send_on_attach && self.submitting.is_none(),
                    |ui| {
                        if icon(
                            ui,
                            t,
                            ic::PAPERCLIP,
                            tr("Insert a file reference from this project"),
                        )
                        .clicked()
                        {
                            self.reference();
                        }
                    },
                );
                let configured = !self.model.is_empty() || self.default_model().is_some();
                let room = bottom.width();
                let can_choose = self.online && !self.locked() && self.accounts.request.is_none();
                if !configured && !busy {
                    // The picker is the only next action. Keep the draft intact.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(can_choose, |ui| {
                            let title = tr("Choose a model");
                            let width = ui
                                .painter()
                                .layout_no_wrap(title.into(), bold(14.), t.text)
                                .size()
                                .x
                                + 68.;
                            let size = vec2(width.min(ui.available_width()), 48.);
                            if control(ui, t, ic::PLUGS_CONNECTED, title, Kind::Primary, size)
                                .on_hover_text(self.prefs.keys.label(keys::Action::Models))
                                .clicked()
                            {
                                self.start_picker();
                            }
                        });
                    });
                    return;
                }
                ui.add_enabled_ui(can_choose, |ui| {
                    let compact = room < 620.;
                    let reserve = if self.has_effort() {
                        if compact {
                            48.
                        } else {
                            132.
                        }
                    } else {
                        0.
                    };
                    self.model_button(
                        ui,
                        (room - 133. - reserve).min(if room > 620. { 246. } else { 315. }),
                    );
                    if self.has_effort() {
                        self.effort_button(ui, compact);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        ui.add_enabled_ui(!self.stopping && self.online, |ui| {
                            let tip = if self.stopping {
                                tr("Stopping…")
                            } else {
                                tr("Stop this turn")
                            };
                            if icon_button(ui, t, ic::STOP, tip, Kind::Stop, Vec2::splat(48.))
                                .clicked()
                            {
                                self.stop();
                            }
                        });
                    } else {
                        let ready = self.online
                            && !self.locked()
                            && !self.conversation.blocked()
                            && !self.draft.trim().is_empty();
                        ui.add_enabled_ui(ready, |ui| {
                            let tip = if keys.ctrl_enter {
                                tr("Ctrl + Enter to send")
                            } else {
                                tr("Send message   Enter")
                            };
                            if icon_button(
                                ui,
                                t,
                                ic::ARROW_UP,
                                tip,
                                Kind::Primary,
                                Vec2::splat(48.),
                            )
                            .clicked()
                            {
                                send = true;
                            }
                        });
                    }
                    let hint = if self.stopping {
                        tr("Stopping…")
                    } else if busy || !self.online || self.conversation.blocked() {
                        return;
                    } else if self.locked() {
                        tr("Waiting for Kepik…")
                    } else if !self.prefs.hints {
                        return;
                    } else if keys.ctrl_enter {
                        tr("Ctrl + Enter to send")
                    } else {
                        tr("Shift + Enter for a new line")
                    };
                    let font = FontId::proportional(12.5);
                    let width = ui
                        .painter()
                        .layout_no_wrap(hint.into(), font.clone(), t.muted)
                        .size()
                        .x;
                    if ui.available_width() >= width + 16. {
                        ui.label(RichText::new(hint).font(font).color(t.muted));
                    }
                });
            });
        });
        if toggle_clicked {
            self.editor.toggle();
            self.focus = true;
            ui.ctx().request_repaint();
        } else if send {
            self.submit();
        }
    }
    fn reference(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title(tr("Reference a project file"))
            .set_directory(&self.project)
            .pick_file()
        {
            let Ok(root) = self.project.canonicalize() else {
                self.error = tr("Project unavailable.").into();
                return;
            };
            let relative = path
                .canonicalize()
                .ok()
                .and_then(|p| p.strip_prefix(&root).ok().map(PathBuf::from));
            let Some(name) = relative
                .as_ref()
                .and_then(|p| p.to_str())
                .filter(|s| !s.chars().any(char::is_control))
            else {
                self.error = tr("Select a file inside the open folder.").into();
                return;
            };
            if !self.draft.is_empty() {
                self.draft.push(' ');
            }
            self.draft.push_str(&format!(
                "\u{60}{}\u{60} ",
                name.replace('\\', "/").replace('\u{60}', "\\\u{60}")
            ));
            self.focus = true;
        }
    }
}

#[test]
fn dock_moves_only_between_views_and_never_overshoots_the_window() {
    let ctx = Context::default();
    let frame = |time, welcome, motion, bottom| {
        let mut geometry = Vec2::ZERO;
        let _ = ctx.run(
            RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                geometry =
                    dock_position(ctx, welcome, motion, vec2(300., 152.), vec2(bottom, 122.));
            },
        );
        geometry
    };
    assert_eq!(frame(0., true, true, 600.), vec2(300., 152.));
    assert_eq!(frame(1., false, true, 600.), vec2(300., 152.));
    let moving = frame(1.09, false, true, 600.);
    assert!((400.0..560.).contains(&moving.x));
    assert!((122.0..152.).contains(&moving.y));
    assert_eq!(frame(1.27, false, true, 600.), vec2(600., 122.));
    assert_eq!(frame(1.5, false, true, 430.), vec2(430., 122.));
    assert_eq!(frame(1.6, true, false, 430.), vec2(300., 152.));
    assert_eq!(frame(1.7, false, false, 430.), vec2(430., 122.));
}

#[test]
fn selected_history_keeps_its_fill_on_hover_and_motion_can_snap() {
    let ctx = Context::default();
    let theme = Theme::new(Color32::BLUE, false, true);
    let render = |time: f64, selected: bool, motion: bool| {
        let out = ctx.run(
            RawInput {
                time: Some(time),
                events: vec![Event::PointerMoved(pos2(80., 30.))],
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let (rect, response) = ui.allocate_exact_size(vec2(228., 48.), Sense::click());
                    if time > 0. {
                        assert!(response.hovered());
                    }
                    let mut themed = theme;
                    themed.motion = motion;
                    paint_history_selection(&response, rect, ui.painter(), themed, selected);
                });
            },
        );
        let rects = out.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Rect(r) => Some(r),
            _ => None,
        });
        let fill = rects.clone().any(|r| r.fill == theme.accent);
        let marker = rects
            .filter(|r| r.fill == theme.tint)
            .map(|r| r.rect.height())
            .next();
        (fill, marker)
    };
    assert_eq!(render(0., false, true).1, None);
    let first = render(0.10, true, true).1.unwrap();
    let moving = render(0.14, true, true).1.unwrap();
    let (fill, settled) = render(0.15, true, false);
    assert!(fill && first < moving && moving < settled.unwrap());
    assert_eq!(render(0.16, false, false), (false, None));
}

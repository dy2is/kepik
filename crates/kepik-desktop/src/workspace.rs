use super::*;
use design::{bold, control, icon, Kind};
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
        Frame::NONE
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
                    ui.add(
                        TextEdit::singleline(&mut self.filter)
                            .frame(false)
                            .vertical_align(Align::Center)
                            .hint_text(tr("Search conversations"))
                            .font(FontId::proportional(14.))
                            .desired_width(ui.available_width()),
                    );
                });
            });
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
                            let font = if active {
                                bold(14.5)
                            } else {
                                FontId::proportional(15.)
                            };
                            let ink = if active { t.text } else { t.muted };
                            let mut job = egui::text::LayoutJob::simple(
                                title.to_owned(),
                                font,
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
                            let radius = if active { 16 } else { 21 };
                            if active || response.hovered() {
                                p.rect_filled(
                                    rect,
                                    radius,
                                    if response.hovered() {
                                        t.high
                                    } else {
                                        t.surface
                                    },
                                );
                            }
                            if active {
                                let marker = Rect::from_center_size(
                                    rect.left_center() + vec2(6., 0.),
                                    vec2(4., height * 0.52),
                                );
                                p.rect_filled(marker, 2, t.tint);
                            }
                            if response.has_focus() {
                                p.rect_stroke(
                                    rect,
                                    radius,
                                    Stroke::new(1.5_f32, t.primary),
                                    StrokeKind::Inside,
                                );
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
        let edit_h = self
            .editor
            .height(bottom - top, welcome, narrow, self.draft.is_empty());
        let edit_y = if expanded {
            top + 6.
        } else if welcome {
            let banner_h = if narrow { 124. } else { 178. };
            let y = top + banner_h + ((bottom - top - banner_h - edit_h - 35.) * 0.42).max(0.);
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
            let y = bottom - edit_h - 6.;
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
                    let text = design::elide(
                        ui.painter(),
                        &self.error,
                        FontId::proportional(14.),
                        cw - 132.,
                    );
                    ui.label(RichText::new(text).size(14.).color(t.error))
                        .on_hover_text(&self.error);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if control(ui, t, "", action, Kind::Soft, vec2(112., 38.)).clicked() {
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
        let stroke = if focused {
            Stroke::new(1.5_f32, t.primary.gamma_multiply(0.75))
        } else {
            Stroke::new(1.0_f32, t.outline)
        };
        ui.painter()
            .rect_filled(r.translate(vec2(0., 4.)), 30, t.high);
        ui.painter()
            .rect(r, 30, t.paper, stroke, StrokeKind::Inside);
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
            let button = icon(ui, t, glyph, &tip);
            button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &tip));
            toggle_clicked = button.clicked();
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
                ui.add_enabled_ui(
                    self.online && !self.locked() && self.accounts.request.is_none(),
                    |ui| {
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
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        ui.add_enabled_ui(!self.stopping && self.online, |ui| {
                            if control(ui, t, ic::STOP, "", Kind::Primary, vec2(48., 48.))
                                .on_hover_text(tr("Stop this turn"))
                                .clicked()
                            {
                                self.stop();
                            }
                        });
                    } else {
                        let ready = configured
                            && self.online
                            && !self.locked()
                            && !self.conversation.blocked()
                            && !self.draft.trim().is_empty();
                        ui.add_enabled_ui(ready, |ui| {
                            if control(ui, t, ic::ARROW_UP, "", Kind::Primary, vec2(48., 48.))
                                .on_hover_text(if keys.ctrl_enter {
                                    tr("Ctrl + Enter to send")
                                } else {
                                    tr("Send message   Enter")
                                })
                                .clicked()
                            {
                                send = true;
                            }
                        });
                    }
                    if self.prefs.hints
                        && ui.available_width() > 224.
                        && (bottom.width() > 640.
                            || (self.editor.expanded && bottom.width() > 500.))
                        && configured
                    {
                        let hint = if self.stopping {
                            tr("Stopping…")
                        } else if busy {
                            tr("Working…")
                        } else if self.locked() {
                            tr("Connecting…")
                        } else {
                            if keys.ctrl_enter {
                                tr("Ctrl + Enter to send")
                            } else {
                                tr("Shift + Enter for a new line")
                            }
                        };
                        ui.label(RichText::new(hint).size(12.5).color(t.muted));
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

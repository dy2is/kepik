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
                if icon(ui, t, ic::SIDEBAR, "Collapse sidebar").clicked() {
                    self.prefs.compact = true;
                    self.save(ui.ctx());
                }
            });
        });
        ui.add_space(23.);
        ui.add_enabled_ui(!self.locked() && !self.session.is_empty(), |ui| {
            if control(
                ui,
                t,
                ic::NOTE_PENCIL,
                "New conversation",
                Kind::Tonal,
                vec2(ui.available_width(), 54.),
            )
            .on_hover_text("Ctrl+N")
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
                    "Settings",
                    Kind::Plain,
                    vec2(ui.available_width(), 48.),
                )
                .on_hover_text("F2")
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
                    ui.label(RichText::new(ic::MAGNIFYING_GLASS).size(19.).color(t.muted));
                    ui.add(
                        TextEdit::singleline(&mut self.filter)
                            .frame(false)
                            .vertical_align(Align::Center)
                            .hint_text("Search conversations")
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
                        .unwrap_or("Untitled conversation");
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
                                "Waiting for Kepik"
                            } else if q.is_empty() {
                                "No saved conversations in this folder."
                            } else {
                                "No conversations match."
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
    pub fn workspace(&mut self, ui: &mut Ui, wide: bool) {
        let t = self.theme;
        let rect = ui.max_rect();
        let w = rect.width();
        let narrow = w < 605.;
        let welcome = self.conversation.is_empty();
        area(
            ui,
            "topbar",
            Rect::from_min_size(rect.min, vec2(w, 50.)),
            |ui| {
                ui.horizontal_centered(|ui| {
                    if !wide && (!self.sessions.is_empty() || !self.session.is_empty()) {
                        if icon(ui, t, ic::SIDEBAR, "Show conversations").clicked() {
                            if ui.ctx().screen_rect().width() >= 920. {
                                self.prefs.compact = false;
                                self.save(ui.ctx());
                            } else {
                                self.panel = Some(Panel::History);
                            }
                        }
                        if !self.session.is_empty()
                            && icon(ui, t, ic::NOTE_PENCIL, "New conversation").clicked()
                        {
                            self.fresh();
                        }
                    }
                    let name = if welcome {
                        "Open folder".to_owned()
                    } else {
                        self.project_name().to_owned()
                    };
                    let label = if w < 510. { "" } else { &name };
                    let width = if label.is_empty() {
                        42.
                    } else {
                        (w * 0.36).min(260.)
                    };
                    if control(ui, t, ic::FOLDER_OPEN, label, Kind::Plain, vec2(width, 44.))
                        .on_hover_text(format!("Open folder   Ctrl+O\n{}", self.project.display()))
                        .clicked()
                    {
                        self.change_project(ui.ctx());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !wide && icon(ui, t, ic::GEAR, "Settings").clicked() {
                            self.panel = Some(Panel::Settings);
                        }
                        let text = if !self.online {
                            if self.offline {
                                "Disconnected"
                            } else {
                                "Connecting"
                            }
                        } else if (!self.session.is_empty() || self.default_model().is_some())
                            && self.tools.iter().any(|s| s == "edit")
                            && self.route != "Gemini API (text)"
                        {
                            "Can edit files"
                        } else {
                            "Project access"
                        };
                        if control(
                            ui,
                            t,
                            ic::SLIDERS_HORIZONTAL,
                            text,
                            Kind::Plain,
                            vec2(171., 42.),
                        )
                        .on_hover_text("Review project access")
                        .clicked()
                        {
                            self.panel = Some(Panel::Access);
                        }
                    });
                });
            },
        );
        let top = rect.top() + 56.;
        let cw = (w - 10.).min(760.);
        let cx = rect.center().x;
        let error_h = if self.error.is_empty() { 0. } else { 56. };
        let bottom = rect.bottom() - error_h;
        let edit_h = if !welcome {
            if narrow {
                112.
            } else {
                122.
            }
        } else if narrow {
            132.
        } else {
            152.
        };
        let edit_y = if welcome {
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
                "Working in",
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
                self.conversation.show(ui, &t)
            });
            y
        };
        let edit = Rect::from_min_size(pos2(cx - cw / 2., edit_y), vec2(cw, edit_h));
        self.composer(ui, edit);
        if welcome && edit.bottom() + 30. < bottom {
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
                    let action = if self.offline { "Reconnect" } else { "Dismiss" };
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
        let text = Rect::from_min_max(r.min + vec2(21., 15.), r.max - vec2(20., 61.));
        let mut send = false;
        area(ui, "input", text, |ui| {
            if focused
                && self.panel.is_none()
                && !busy
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
            {
                send = true;
            }
            ui.add_enabled_ui(self.submitting.is_none() && !self.send_on_attach, |ui| {
                ScrollArea::vertical()
                    .max_height(text.height())
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let response = ui.add(
                            TextEdit::multiline(&mut self.draft)
                                .id(id)
                                .frame(false)
                                .font(FontId::proportional(17.))
                                .desired_rows(2)
                                .desired_width(text.width())
                                .hint_text(if busy {
                                    "Write your next message…"
                                } else {
                                    "Ask a question or describe a change…"
                                })
                                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
                        );
                        if self.focus && self.panel.is_none() {
                            response.request_focus();
                            self.focus = false;
                        }
                    });
            });
        });
        let bottom = Rect::from_min_max(
            pos2(r.left() + 14., r.bottom() - 58.),
            r.max - vec2(10., 10.),
        );
        area(ui, "actions", bottom, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add_enabled_ui(!self.send_on_attach && self.submitting.is_none(), |ui| {
                    if icon(
                        ui,
                        t,
                        ic::PAPERCLIP,
                        "Insert a file reference from this project",
                    )
                    .clicked()
                    {
                        self.reference();
                    }
                });
                let model = if self.model.is_empty() {
                    self.default_model()
                } else {
                    Some(self.model.as_str())
                };
                let title = if self.route == "Using ChatGPT plan" {
                    format!("ChatGPT plan  /  {}", self.model)
                } else {
                    model.unwrap_or_default().to_owned()
                };
                let configured = model.is_some();
                let font = FontId::proportional(14.);
                if configured {
                    let text = design::elide(
                        ui.painter(),
                        &title,
                        font.clone(),
                        (bottom.width() - 155.).min(320.),
                    );
                    ui.label(RichText::new(text).font(font).color(t.muted))
                        .on_hover_text(format!("{}  {title}", self.route));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        ui.add_enabled_ui(!self.stopping && self.online, |ui| {
                            if control(ui, t, ic::STOP, "", Kind::Primary, vec2(48., 48.))
                                .on_hover_text("Stop this turn")
                                .clicked()
                            {
                                self.stop();
                            }
                        });
                    } else if !configured && self.online && !self.draft.trim().is_empty() {
                        if control(
                            ui,
                            t,
                            ic::GEAR,
                            "Open settings",
                            Kind::Primary,
                            vec2(176., 46.),
                        )
                        .clicked()
                        {
                            self.panel = Some(Panel::Settings);
                        }
                    } else {
                        let ready = self.online
                            && !self.locked()
                            && !self.conversation.blocked()
                            && !self.draft.trim().is_empty();
                        ui.add_enabled_ui(ready, |ui| {
                            if control(ui, t, ic::ARROW_UP, "", Kind::Primary, vec2(48., 48.))
                                .on_hover_text("Send message   Enter")
                                .clicked()
                            {
                                send = true;
                            }
                        });
                    }
                    if bottom.width() > 590. && title.chars().count() < 32 && configured {
                        let hint = if self.stopping {
                            "Stopping…"
                        } else if busy {
                            "Working…"
                        } else if self.locked() {
                            "Connecting…"
                        } else {
                            "Shift + Enter for a new line"
                        };
                        ui.label(RichText::new(hint).size(12.5).color(t.muted));
                    }
                });
            });
        });
        if send {
            self.submit();
        }
    }
    fn reference(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Reference a project file")
            .set_directory(&self.project)
            .pick_file()
        {
            let Ok(root) = self.project.canonicalize() else {
                self.error = "Project unavailable.".into();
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
                self.error = "Select a file inside the open folder.".into();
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

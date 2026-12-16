use super::*;
use design::{bold, control, icon, Kind};
use egui_phosphor::regular as ic;

pub(super) fn group(ui: &mut Ui, t: Theme, f: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(t.container)
        .inner_margin(Margin::symmetric(16, 10))
        .corner_radius(22)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            f(ui);
        });
}
pub(super) fn subtitle(ui: &mut Ui, t: Theme, text: &str) {
    ui.label(RichText::new(text).size(14.).color(t.muted));
}
pub(super) fn action(ui: &mut Ui, t: Theme, icon: &str, label: &str) -> bool {
    control(
        ui,
        t,
        icon,
        label,
        Kind::Plain,
        vec2(ui.available_width(), 46.),
    )
    .clicked()
}

// The header stays put on page changes. Rapid backtracking should not pulse.
#[derive(Clone, Copy)]
struct PageChange {
    page: Id,
    depth: u8,
    start: Option<(f64, f32)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct PageMotion {
    alpha: f32,
    shift: f32,
}

impl PageMotion {
    const STILL: Self = Self {
        alpha: 1.,
        shift: 0.,
    };

    fn body(self, ui: &mut Ui, show: impl FnOnce(&mut Ui)) {
        // Move paint and hit targets together. Measure the unshifted bounds so
        // the dialog does not expand or drift relative to its center anchor.
        let delta = vec2(self.shift, 0.);
        let bounds = ui.available_rect_before_wrap().translate(delta);
        let mut body = ui.new_child(UiBuilder::new().max_rect(bounds));
        body.multiply_opacity(self.alpha);
        show(&mut body);
        ui.advance_cursor_after_rect(body.min_rect().translate(-delta));
    }
}

fn transition(ctx: &Context, page: Id, depth: u8, enabled: bool) -> PageMotion {
    let id = Id::new("settings-fade");
    let now = ctx.input(|i| i.time);
    let start = ctx.data_mut(|d| {
        let start = match d.get_temp::<PageChange>(id) {
            None => None,
            Some(_) if !enabled => None,
            Some(old) if old.page == page => old.start,
            Some(old) if old.start.is_some_and(|(t, _)| now - t < 0.14) => None,
            Some(old) => Some((
                now,
                (f32::from(depth) - f32::from(old.depth)).clamp(-1., 1.),
            )),
        };
        d.insert_temp(id, PageChange { page, depth, start });
        start
    });
    let Some((at, direction)) = start else {
        return PageMotion::STILL;
    };
    let elapsed = (now - at).max(0.) as f32;
    if elapsed >= 0.32 || (direction == 0. && elapsed >= 0.14) {
        return PageMotion::STILL;
    }
    ctx.request_repaint();
    PageMotion {
        alpha: 1. - 0.25 * (1. - elapsed / 0.14).max(0.).powi(2),
        shift: 20. * direction * design::motion::Spring::Spatial.remaining(elapsed),
    }
}

impl Desktop {
    fn back(&mut self) {
        if self.panel == Some(Panel::Models)
            && self.picker.source.is_some()
            && self.accounts.request.is_none()
        {
            self.picker = models::Picker::default();
            self.accounts.models.clear();
            self.accounts.query.clear();
            self.accounts.message.clear();
            return;
        }
        if self.panel == Some(Panel::Accounts) {
            if self.accounts.entry.take().is_some() {
                return;
            }
            if !self.accounts.models.is_empty() {
                self.accounts.models.clear();
                self.accounts.query.clear();
                self.accounts.message.clear();
                return;
            }
            self.panel = Some(if self.from_picker {
                Panel::Models
            } else {
                Panel::Settings
            });
            self.from_picker = false;
            return;
        }
        if self.panel == Some(Panel::Keys) && self.sheet.from_help {
            self.panel = Some(Panel::Help);
            self.sheet = Default::default();
            return;
        }
        if matches!(
            self.panel,
            Some(Panel::Project | Panel::Chat | Panel::Display | Panel::Keys)
        ) {
            self.panel = Some(Panel::Settings);
            return;
        }
        self.panel = None;
        self.focus = true;
    }
    pub fn modal(&mut self, ctx: &Context) {
        let reveal = chrome::reveal(
            ctx,
            "dialog-motion",
            self.panel.is_some(),
            self.theme.motion,
        );
        let k = reveal.opacity;
        if self.panel.is_some() {
            self.closing_panel = self.panel;
        }
        if k <= 0.001 && self.panel.is_none() {
            self.closing_panel = None;
            ctx.data_mut(|d| d.remove::<PageChange>(Id::new("settings-fade")));
        }
        let Some(panel) = self.panel.or(self.closing_panel) else {
            return;
        };
        let t = self.theme;
        let width = ctx.screen_rect().width();
        let w = (width - 90.).clamp(340., 520.).min((width - 60.).max(260.));
        let h = (ctx.screen_rect().height() - 162.).clamp(236., 620.);
        let frame = Frame::NONE
            .corner_radius((16. + 12. * reveal.position).round() as u8)
            .fill(t.surface.gamma_multiply(k))
            .inner_margin(22);
        let id = Id::new("preferences");
        let offset = vec2(0., (1. - reveal.position) * 24.);
        let depth = match panel {
            Panel::Settings | Panel::Help | Panel::History | Panel::Exit | Panel::Effort => 0,
            Panel::Models => u8::from(self.picker.source.is_some()),
            Panel::Accounts => {
                1 + u8::from(self.accounts.entry.is_some() || !self.accounts.models.is_empty())
            }
            _ => 1,
        };
        let page = Id::new((panel, depth, self.accounts.entry.is_some()));
        let motion = transition(ctx, page, depth, t.motion);
        let before = self.prefs;
        let modal = Modal::new(id)
            .area(
                Modal::default_area(id)
                    .fade_in(false)
                    .anchor(Align2::CENTER_CENTER, offset),
            )
            .backdrop_color(Color32::from_black_alpha((125. * k) as u8))
            .frame(frame)
            .show(ctx, |ui| {
                if self.panel.is_none() {
                    ui.disable();
                }
                ui.set_opacity(k);
                ui.set_width(w);
                if panel != Panel::Exit {
                    ui.set_height(h + 64.);
                }
                let bounds = ui.max_rect();
                ui.scope_builder(UiBuilder::new().id_salt(page).max_rect(bounds), |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(bounds.expand(3.)));
                    self.panel_header(ui, panel, w);
                    motion.body(ui, |ui| self.panel_body(ui, panel, page, h));
                });
            });
        if before != self.prefs {
            self.save(ctx);
        }
        if modal.should_close() && self.panel == Some(panel) {
            self.back();
        }
        if self.panel != Some(Panel::Accounts) {
            self.accounts.entry = None;
        }
    }
    fn panel_header(&mut self, ui: &mut Ui, panel: Panel, w: f32) {
        let t = self.theme;
        let name = match panel {
            Panel::Models => tr("Choose a model"),
            Panel::Settings => tr("Settings"),
            Panel::Accounts if self.accounts.entry.is_some() => tr("Connection details"),
            Panel::Accounts if self.accounts.models.is_empty() => tr("Accounts & models"),
            Panel::Accounts => tr("Choose a model"),
            Panel::Display => tr("Appearance"),
            Panel::Chat => tr("Conversation"),
            Panel::Project => tr("Project and tools"),
            Panel::Help => tr("Keyboard shortcuts"),
            Panel::Keys => tr("Edit shortcuts"),
            Panel::Effort => tr("Reasoning effort"),
            Panel::History => tr("Conversations"),
            Panel::Exit => tr("Close Kepik?"),
        };
        ui.horizontal(|ui| {
            let nested = matches!(
                panel,
                Panel::Accounts | Panel::Display | Panel::Chat | Panel::Keys | Panel::Project
            ) || (panel == Panel::Models && self.picker.source.is_some());
            if nested && icon(ui, t, ic::ARROW_LEFT, tr("Back")).clicked() {
                self.back();
            }
            let font = bold(if w < 405. { 19. } else { 24. });
            let title = design::elide(ui.painter(), name, font.clone(), ui.available_width() - 48.);
            let truncated = title != name;
            let heading = ui.label(RichText::new(title).font(font));
            if truncated {
                heading.on_hover_text(name);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon(ui, t, ic::X, tr("Close")).clicked() {
                    self.panel = None;
                    self.focus = true;
                }
            });
        });
        ui.add_space(12.);
    }

    fn panel_body(&mut self, ui: &mut Ui, panel: Panel, page: Id, h: f32) {
        let t = self.theme;
        match panel {
            Panel::Settings
            | Panel::Display
            | Panel::Chat
            | Panel::Project
            | Panel::Help
            | Panel::Keys
            | Panel::Effort => {
                // Keep overflow discoverable at rest, including with keyboard navigation.
                ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                ScrollArea::vertical()
                    .id_salt(page)
                    .max_height(h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match panel {
                        Panel::Settings => self.preferences(ui),
                        Panel::Chat => self.chat_preferences(ui),
                        Panel::Project => self.project_preferences(ui),
                        Panel::Display => self.display_preferences(ui),
                        Panel::Effort => self.effort_options(ui),
                        _ => self.shortcuts(ui, panel == Panel::Keys),
                    });
            }
            Panel::Models => self.model_picker(ui),
            Panel::Accounts => self.connections(ui, h),

            Panel::History => {
                self.search(ui);
                self.history(ui, h - 78.);
            }
            Panel::Exit => {
                ui.label(tr("Closing stops active work and discards unsent drafts. Saved conversations stay on this device."));
                ui.add_space(16.);
                ui.horizontal(|ui| {
                    if control(ui, t, "", tr("Keep open"), Kind::Primary, vec2(156., 46.)).clicked()
                    {
                        self.panel = None;
                    }
                    if control(ui, t, "", tr("Close"), Kind::Plain, vec2(110., 46.)).clicked() {
                        self.close = true;
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                });
            }
        }
    }

    fn connections(&mut self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        if !self.online {
            subtitle(
                ui,
                t,
                tr("Reconnect to the project before managing accounts."),
            );
            return;
        }
        if let Some((_, op)) = &self.accounts.request {
            let label = if op == "connect"
                && matches!(self.accounts.provider.as_str(), "chatgpt" | "openrouter")
            {
                tr("Check your browser for consent. Waiting for the provider…")
            } else {
                tr("Waiting for Kepik…")
            };
            design::motion::waiting(ui, t, label);
            return;
        }
        if !self.accounts.message.is_empty() {
            subtitle(ui, t, &self.accounts.message);
        }
        let plan = plan_info(&self.accounts.info, &self.accounts.provider);
        if let Some(entry) = &mut self.accounts.entry {
            let (secret, value) = match entry {
                Entry::Key(key) => (true, key),
                Entry::Model(id) => (false, id),
            };
            let provider_label = providers(&self.accounts.info)
                .into_iter()
                .find(|p| p.id == self.accounts.provider)
                .map(|p| p.label)
                .unwrap_or_default();
            ui.label(RichText::new(provider_label).font(bold(18.)));
            if let Some(metadata) = plan {
                subtitle(ui,t,tr("Use the dedicated plan key. Check your plan’s overage settings before use."));
                if self.accounts.provider == "minimax-plan" {
                    subtitle(
                        ui,
                        t,
                        tr("After the included quota, MiniMax may use your remaining credits."),
                    );
                }
                if let Some(hint) = metadata["key_hint"].as_str().filter(|v| !v.is_empty()) {
                    subtitle(ui, t, &format!("{} · {hint}", tr("Plan key")));
                }
                if let Some(link) = metadata["manage_url"]
                    .as_str()
                    .filter(|s| s.starts_with("https://"))
                {
                    ui.hyperlink_to(tr("Manage plan"), link);
                }
            }
            let field = ui.add(
                TextEdit::singleline(value)
                    .password(secret)
                    .hint_text(if secret {
                        if plan.is_some() {
                            tr("Plan key")
                        } else {
                            tr("API key")
                        }
                    } else {
                        tr("Exact model ID")
                    })
                    .desired_width(ui.available_width()),
            );
            if secret {
                subtitle(ui,t,tr("Your Windows profile protects saved keys. If encryption is unavailable, the key stays in memory for this session."));
            }
            let valid = !value.trim().is_empty();
            let submit = ui
                .add_enabled_ui(valid, |ui| {
                    control(
                        ui,
                        t,
                        "",
                        if secret {
                            tr("Save key")
                        } else {
                            tr("Select model")
                        },
                        Kind::Primary,
                        vec2(165., 46.),
                    )
                })
                .inner
                .clicked()
                || (valid && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
            if submit {
                let v = value.trim().to_owned();
                self.accounts.entry = None;
                self.settings(if secret {
                    json!({"op":"save_key","provider":self.accounts.provider,"key":v})
                } else {
                    json!({"op":"connect","provider":self.accounts.provider,"model":v})
                });
            }
            return;
        }
        let choosing = !self.accounts.models.is_empty();
        if !choosing {
            preferences::segments(
                ui,
                t,
                &mut self.accounts.filter,
                [(0, tr("All")), (1, tr("Plans")), (2, tr("Connected"))],
            );
        }
        let hint = if choosing {
            tr("Search models")
        } else {
            tr("Search providers")
        };
        ui.add(
            TextEdit::singleline(&mut self.accounts.query)
                .hint_text(hint)
                .desired_width(ui.available_width())
                .margin(Margin::symmetric(14, 11)),
        );
        let query = self.accounts.query.trim().to_lowercase();
        let mut choice = None;
        ScrollArea::vertical()
            .id_salt(("list", choosing))
            .max_height((ui.available_height() - 4.).min(h - 52.).max(96.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut count = 0;
                if choosing {
                    for model in &self.accounts.models {
                        let Some(id) = model["id"].as_str() else {
                            continue;
                        };
                        let name = model["label"].as_str().unwrap_or(id);
                        if !format!("{id} {name}").to_lowercase().contains(&query) {
                            continue;
                        }
                        count += 1;
                        if control(
                            ui,
                            t,
                            ic::CPU,
                            name,
                            Kind::Plain,
                            vec2(ui.available_width(), 44.),
                        )
                        .on_hover_text(id)
                        .clicked()
                        {
                            choice = Some(
                                json!({"op":"start","provider":self.accounts.provider,"model":id}),
                            );
                        }
                    }
                } else {
                    for p in providers(&self.accounts.info) {
                        let plan =
                            p.id == "chatgpt" || plan_info(&self.accounts.info, &p.id).is_some();
                        let connected = has(&self.accounts.info, "keys", &p.id)
                            || has(&self.accounts.info, "saved", &p.id)
                            || matches!(p.id.as_str(), "usage" | "logout" | "forget_router")
                            || (p.id == "chatgpt" && self.accounts.info["connected"] == true)
                            || (p.id == "openrouter" && self.accounts.info["router"] == true);
                        if (self.accounts.filter == 1 && !plan)
                            || (self.accounts.filter == 2 && !connected)
                        {
                            continue;
                        }
                        if !format!("{} {}", p.id, p.label)
                            .to_lowercase()
                            .contains(&query)
                        {
                            continue;
                        }
                        count += 1;
                        let id = p.id;
                        let saved = has(&self.accounts.info, "saved", &id);
                        let keyed = p.key && !has(&self.accounts.info, "keys", &id);
                        let right = usize::from(saved)
                            + usize::from(p.key && !keyed)
                            + usize::from(p.manual && !keyed);
                        let w = ui.available_width() - 48. * right as f32;
                        ui.push_id(&id, |ui| {
                            ui.horizontal(|ui| {
                                let (rect, response) =
                                    ui.allocate_exact_size(vec2(w, 60.), Sense::click());
                                let painter = ui.painter();
                                let hover = response.hovered() || response.has_focus();
                                painter.rect_filled(
                                    rect,
                                    14,
                                    if hover { t.high } else { t.container },
                                );
                                models::mark(ui, t, &id, rect.left_center() + vec2(23., 0.));
                                let width = w - 59.;
                                painter.text(
                                    rect.left_top() + vec2(45., 9.),
                                    Align2::LEFT_TOP,
                                    design::elide(painter, &p.label, bold(16.), width),
                                    bold(16.),
                                    t.text,
                                );
                                let detail = if keyed {
                                    format!("{}   ·   {}", tr("Add key"), p.detail)
                                } else {
                                    p.detail
                                };
                                painter.text(
                                    rect.left_top() + vec2(45., 32.),
                                    Align2::LEFT_TOP,
                                    design::elide(
                                        painter,
                                        &detail,
                                        FontId::proportional(13.5),
                                        width,
                                    ),
                                    FontId::proportional(13.5),
                                    t.muted,
                                );
                                if id != "zai"
                                    && response
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text(detail)
                                        .clicked()
                                {
                                    self.accounts.provider = id.clone();
                                    if keyed {
                                        self.accounts.entry = Some(Entry::Key(String::new()));
                                    } else {
                                        choice = Some(json!({"op":"connect","provider":id}));
                                    }
                                }
                                if p.key
                                    && !keyed
                                    && icon(ui, t, ic::KEY, tr("Change key")).clicked()
                                {
                                    self.accounts.provider = id.clone();
                                    self.accounts.entry = Some(Entry::Key(String::new()));
                                }
                                if p.manual
                                    && !keyed
                                    && icon(ui, t, ic::PENCIL, tr("Enter a model ID")).clicked()
                                {
                                    self.accounts.provider = id.clone();
                                    self.accounts.entry = Some(Entry::Model(String::new()));
                                }
                                if saved && icon(ui, t, ic::TRASH, tr("Forget saved key")).clicked()
                                {
                                    choice = Some(json!({"op":"forget_key","provider":id}));
                                }
                            });
                        });
                    }
                }
                if count == 0 {
                    subtitle(ui, t, tr("No matches. Try a shorter name."));
                }
            });
        if let Some(request) = choice {
            if request["op"] == "start" && self.locked() {
                self.accounts.message = tr("Finish this turn before switching.").into();
            } else {
                self.settings(request);
            }
        }
    }
}

fn plan_info<'a>(info: &'a Value, id: &str) -> Option<&'a Value> {
    info["presets"]
        .as_array()?
        .iter()
        .find(|p| p["id"] == id && p["plan"] == true)
}
pub(super) fn has(info: &Value, field: &str, id: &str) -> bool {
    info[field]
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == id))
}
pub(super) struct Provider {
    pub id: String,
    pub label: String,
    detail: String,
    key: bool,
    manual: bool,
}
pub(super) fn providers(info: &Value) -> Vec<Provider> {
    let mut list = Vec::new();
    let mut add = |id: &str, label: &str, detail: &str, key, manual| {
        list.push(Provider {
            id: id.into(),
            label: label.into(),
            detail: detail.into(),
            key,
            manual,
        });
    };
    add(
        "chatgpt",
        "ChatGPT",
        if info["connected"] == true {
            tr("Connected   ·   View plan models")
        } else {
            tr("Sign in with an eligible ChatGPT plan")
        },
        false,
        false,
    );
    if info["registration"] == true || info["connected"] == true {
        add(
            "usage",
            tr("Manage ChatGPT usage"),
            tr("Open your plan in the browser"),
            false,
            false,
        );
        add(
            "logout",
            tr("Sign out of ChatGPT"),
            tr("Remove access on this device"),
            false,
            false,
        );
    }
    add(
        "openrouter",
        "OpenRouter",
        if info["router"] == true {
            tr("Connected   ·   View models")
        } else {
            tr("Authorize a key with your OpenRouter credits")
        },
        false,
        false,
    );
    if info["router"] == true || info["router_saved"] == true {
        add(
            "forget_router",
            tr("Disconnect OpenRouter"),
            tr("Forget local access. Revoke the key in OpenRouter."),
            false,
            false,
        );
    }
    add(
        "openai",
        tr("OpenAI API"),
        tr("Separate API billing"),
        true,
        false,
    );
    add(
        "anthropic",
        tr("Anthropic API"),
        tr("Separate API billing"),
        true,
        false,
    );
    add("google", tr("Gemini API"), tr("Text only"), true, false);
    if has(info, "saved", "zai") {
        add(
            "zai",
            "Z.ai Coding Plan",
            tr("Unsupported here. Remove saved access."),
            false,
            false,
        );
    }
    add(
        "compatible",
        tr("Compatible API"),
        tr("Configured Chat Completions server"),
        false,
        true,
    );
    for p in info["presets"].as_array().into_iter().flatten() {
        if let (Some(id), Some(label), Some(origin)) =
            (p["id"].as_str(), p["label"].as_str(), p["origin"].as_str())
        {
            add(
                id,
                label,
                if p["plan"] == true {
                    tr("Coding subscription key")
                } else {
                    origin
                },
                true,
                true,
            );
        }
    }
    list
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_actions_are_based_on_the_daemon_snapshot() {
        let rows = providers(
            &json!({"connected":true,"saved":["go"],"presets":[{"id":"go","label":"OpenCode Go","origin":"fixture"}]}),
        );
        assert!(rows.iter().any(|p| p.id == "logout"));
        assert!(!rows.iter().any(|p| p.id == "forget_router"));
        assert!(rows.iter().any(|p| p.id == "go" && p.manual && p.key));
        assert!(!rows.iter().any(|p| p.id == "chatgpt" && p.key));
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn page_body_follows_depth_without_changing_parent_bounds() {
        let ctx = Context::default();
        let frame = |time, depth, enabled| {
            let mut motion = PageMotion::STILL;
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    motion = transition(ctx, Id::new(depth), depth, enabled);
                    CentralPanel::default().show(ctx, |ui| {
                        let mut area = ui.new_child(UiBuilder::new());
                        let left = area.max_rect().left();
                        motion.body(&mut area, |body| {
                            let (rect, hit) =
                                body.allocate_exact_size(vec2(120., 40.), Sense::click());
                            assert_eq!(rect, hit.rect);
                            assert!((rect.left() - left - motion.shift).abs() < 0.1);
                        });
                        assert!((area.min_rect().width() - 120.).abs() < 0.1);
                    });
                },
            );
            motion
        };
        assert_eq!(frame(0., 0, true), PageMotion::STILL);
        assert_eq!(frame(1., 1, true).shift, 20.);
        assert!((1.0..18.0).contains(&frame(1.1, 1, true).shift));
        assert_eq!(frame(1.4, 1, true), PageMotion::STILL);
        assert_eq!(frame(2., 0, true).shift, -20.);
        assert_eq!(frame(2.01, 1, true), PageMotion::STILL);
        assert_eq!(frame(3., 0, false), PageMotion::STILL);
    }

    #[test]
    fn page_fade_is_brief_and_stops_on_back_or_reduced_motion() {
        let ctx = Context::default();
        let frame = |time, page, enabled| {
            let mut alpha = 0.;
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                alpha = transition(ctx, Id::new(page), 0, enabled).alpha
            });
            alpha
        };
        assert_eq!(frame(0., "settings", true), 1.);
        assert_eq!(frame(1., "display", true), 0.75);
        assert!((0.93..0.95).contains(&frame(1.07, "display", true)));
        assert_eq!(frame(1.15, "display", true), 1.);
        assert_eq!(frame(2., "settings", true), 0.75);
        assert_eq!(frame(2.04, "display", true), 1.);
        assert_eq!(frame(3., "settings", false), 1.);
        assert_eq!(frame(3.01, "settings", true), 1.);
    }
}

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
            self.panel = Some(Panel::Settings);
            return;
        }
        if self.panel == Some(Panel::Access) {
            self.panel = Some(Panel::Settings);
            return;
        }
        self.panel = None;
        self.focus = true;
    }
    pub fn modal(&mut self, ctx: &Context) {
        let k = chrome::progress(
            ctx,
            "dialog-motion",
            self.panel.is_some(),
            self.theme.motion,
        );
        if self.panel.is_some() {
            self.closing_panel = self.panel;
        }
        if k <= 0.001 && self.panel.is_none() {
            self.closing_panel = None;
        }
        let Some(panel) = self.panel.or(self.closing_panel) else {
            return;
        };
        let t = self.theme;
        let width = ctx.screen_rect().width();
        let w = (width - 90.).clamp(340., 520.).min((width - 60.).max(260.));
        let h = (ctx.screen_rect().height() - 162.).clamp(236., 620.);
        let frame = Frame::NONE
            .corner_radius(30)
            .fill(t.surface.gamma_multiply(k))
            .inner_margin(22);
        let id = Id::new("preferences");
        let offset = vec2(0., (1. - k) * 34.);
        let modal = Modal::new(id)
            .area(Modal::default_area(id).fade_in(false).anchor(Align2::CENTER_CENTER,offset))
            .backdrop_color(Color32::from_black_alpha((125.*k) as u8))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_opacity(k);
                if self.panel.is_none(){ui.disable();}
                ui.set_width(w);
                if matches!(panel, Panel::Settings | Panel::Accounts | Panel::History | Panel::Models) {
                    ui.set_height(h + 64.);
                }
                let name = match panel {
                    Panel::Models => tr("Choose a model"),
                    Panel::Settings => tr("Settings"),
                    Panel::Accounts if self.accounts.entry.is_some() => tr("Connection details"),
                    Panel::Accounts if self.accounts.models.is_empty() => tr("Accounts & models"),
                    Panel::Accounts => tr("Choose a model"),
                    Panel::Access => tr("Project access"),
                    Panel::History => tr("Conversations"),
                    Panel::Exit => tr("Close Kepik?"),
                };
                ui.horizontal(|ui| {
                    if (matches!(panel,Panel::Accounts|Panel::Access) || (panel==Panel::Models && self.picker.source.is_some())) && icon(ui, t, ic::ARROW_LEFT, tr("Back")).clicked() {
                        self.back();
                    }
                    ui.label(RichText::new(name).font(bold(24.)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon(ui, t, ic::X, tr("Close")).clicked() {
                            self.panel = None;
                            self.focus = true;
                        }
                    });
                });
                ui.add_space(12.);
                match panel {
                    Panel::Settings => {
                        ScrollArea::vertical()
                            .max_height(h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| self.preferences(ui));
                    }
                    Panel::Models => self.model_picker(ui),
                    Panel::Accounts => self.connections(ui, h),
                    Panel::Access => self.access(ui, ctx),
                    Panel::History => {
                        self.search(ui);
                        self.history(ui, h - 78.);
                    }
                    Panel::Exit => {
                        ui.label(tr("Closing stops active work and discards unsent drafts. Saved conversations stay on this device."));
                        ui.add_space(16.);
                        ui.horizontal(|ui| {
                            if control(ui, t, "", tr("Keep open"), Kind::Tonal, vec2(134., 46.))
                                .clicked()
                            {
                                self.panel = None;
                            }
                            if control(ui, t, "", tr("Close"), Kind::Primary, vec2(110., 46.)).clicked()
                            {
                                self.close = true;
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                        });
                    }
                }
            });
        if modal.should_close() && self.panel == Some(panel) {
            self.back();
        }
        if self.panel != Some(Panel::Accounts) {
            self.accounts.entry = None;
        }
    }
    fn access(&mut self, ui: &mut Ui, ctx: &Context) {
        let t = self.theme;
        group(ui, t, |ui| {
            ui.label(RichText::new(self.project.display().to_string()).font(bold(16.)));
            let detail = if self.tools.iter().any(|a| a == "edit") {
                tr("Kepik can read and change files inside this folder without asking for each edit.")
            } else {
                tr("File editing is unavailable.")
            };
            subtitle(ui, t, detail);
        });
        ui.add_space(10.);
        ui.label(RichText::new(tr("Tools reported by the daemon")).font(bold(15.)));
        subtitle(ui, t, &self.tools.join(", "));
        if self.route == "Gemini API (text)" {
            subtitle(ui, t, tr("The selected connection only supports text."));
        }
        if action(ui, t, ic::FOLDER_OPEN, tr("Open another folder")) {
            self.change_project(ctx);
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
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    if op == "connect"
                        && matches!(self.accounts.provider.as_str(), "chatgpt" | "openrouter")
                    {
                        tr("Check your browser for consent. Waiting for the provider…")
                    } else {
                        tr("Waiting for Kepik…")
                    },
                );
            });
            return;
        }
        if !self.accounts.message.is_empty() {
            subtitle(ui, t, &self.accounts.message);
        }
        if let Some(entry) = &mut self.accounts.entry {
            let (secret, value) = match entry {
                Entry::Key(key) => (true, key),
                Entry::Model(id) => (false, id),
            };
            ui.label(RichText::new(&self.accounts.provider).font(bold(18.)));
            let field = ui.add(
                TextEdit::singleline(value)
                    .password(secret)
                    .hint_text(if secret {
                        tr("API key")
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
                                if response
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
    add(
        "zai",
        "Z.ai Coding Plan",
        tr("Coding subscription key"),
        true,
        true,
    );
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
            add(id, label, origin, true, true);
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

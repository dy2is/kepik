//! Model names and marks are display hints only. Requests always use the exact catalog ID.
use super::*;
use design::{shape, type_scale, Kind};
mod catalog;
use crate::design::icons as ic;
pub(crate) use catalog::preview;

fn recent_models<'a>(sessions: &'a [Value], catalog: &[Value], source: &str) -> Vec<&'a str> {
    let mut used = Vec::new();
    for row in sessions {
        if let Some(history) = row["recent_models"].as_array() {
            for item in history {
                if item["provider"] == source {
                    if let Some(id) = item["model"].as_str() {
                        used.push((item["at"].as_i64().unwrap_or_default(), id));
                    }
                }
            }
        }
    }
    used.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let mut recent = Vec::new();
    for (_, id) in used {
        if !recent.contains(&id) && catalog.iter().any(|m| m["id"] == id && m["chat"] != false) {
            recent.push(id);
        }
        if recent.len() == 3 {
            break;
        }
    }
    recent
}

fn pretty(id: &str) -> String {
    let leaf = id.rsplit('/').next().unwrap_or(id);
    let mut parts = leaf
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "gpt" | "glm" | "oss" | "xl" | "ai" | "vl" | "r1" => s.to_ascii_uppercase(),
            "deepseek" => "DeepSeek".into(),
            "minimax" => "MiniMax".into(),
            "llama" => "Llama".into(),
            "o1" | "o3" | "o4" => s.to_owned(),
            _ => {
                let mut chars = s.chars();
                chars.next().unwrap().to_uppercase().collect::<String>() + chars.as_str()
            }
        })
        .collect::<Vec<_>>();
    // Anthropic encodes the major and minor version as separate segments.
    if parts.first().is_some_and(|s| s == "Claude") {
        if let Some(i) = parts.windows(2).position(|pair| {
            pair.iter()
                .all(|v| v.len() == 1 && v.as_bytes()[0].is_ascii_digit())
        }) {
            let minor = parts.remove(i + 1);
            parts[i].push('.');
            parts[i].push_str(&minor);
        }
    }
    parts.join(" ")
}

fn brand(id: &str) -> Option<&'static str> {
    let id = id.to_ascii_lowercase();
    if matches!(id.as_str(), "alibaba-plan" | "qwen-plan") {
        return Some("qwen");
    }
    let name = id.rsplit('/').next()?.split(['-', '_', ':']).next()?;
    match name {
        "gpt" | "o1" | "o3" | "o4" | "chatgpt" | "openai" | "codex" => Some("openai"),
        "anthropic" | "claude" => Some("claude"),
        "google" | "gemini" | "gemma" => Some("gemini"),
        "deepseek" => Some("deepseek"),
        "grok" | "xai" => Some("grok"),
        "llama" | "meta" => Some("meta"),
        "mistral" | "codestral" | "mixtral" => Some("mistral"),
        "glm" | "zai" => Some("zai"),
        "kimi" | "moonshot" => Some("kimi"),
        "minimax" => Some("minimax"),
        "sonar" | "perplexity" => Some("perplexity"),
        "openrouter" => Some("openrouter"),
        "cohere" | "command" => Some("cohere"),
        q if q.starts_with("qwen") => Some("qwen"),
        _ => None,
    }
}

fn mark_bytes(name: &str) -> Option<&'static [u8]> {
    macro_rules! marks { ($($v:literal),*) => {match name{
        $($v=>Some(include_bytes!(concat!("../assets/marks/",$v,".png")))),*,
        _=>None,
    }} }
    marks!(
        "openai",
        "claude",
        "gemini",
        "deepseek",
        "grok",
        "meta",
        "mistral",
        "zai",
        "kimi",
        "minimax",
        "perplexity",
        "openrouter",
        "cohere",
        "qwen"
    )
}
fn mark_sized(ui: &Ui, t: Theme, id: &str, center: Pos2, size: f32) {
    let texture = brand(id).and_then(|name| {
        let key = Id::new(("brand", name));
        if let Some(texture) = ui.data(|d| d.get_temp::<TextureHandle>(key)) {
            return Some((texture, name));
        }
        let rgba = image::load_from_memory(mark_bytes(name)?)
            .ok()?
            .thumbnail(72, 72)
            .into_rgba8();
        let image = ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        );
        let texture = ui.ctx().load_texture(name, image, TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(key, texture.clone()));
        Some((texture, name))
    });
    let p = ui.painter();
    if let Some((tex, name)) = texture {
        let color = if matches!(name, "openai" | "grok" | "zai") {
            t.text
        } else {
            Color32::WHITE
        };
        p.image(
            tex.id(),
            Rect::from_center_size(center, Vec2::splat(size)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            color,
        );
    } else {
        p.text(
            center,
            Align2::CENTER_CENTER,
            ic::CPU,
            design::symbol(size),
            t.primary,
        );
    }
}

pub(super) fn mark(ui: &Ui, t: Theme, id: &str, center: Pos2) {
    mark_sized(ui, t, id, center, 21.);
}

#[derive(Default)]
pub(super) struct Picker {
    pub pending: Option<u64>,
    pub switching: Option<u64>,
    pub source: Option<String>,
    focus: bool,
}
impl Desktop {
    pub(super) fn model_sources(&self) -> Vec<(String, String)> {
        let info = &self.accounts.info;
        let mut sources = Vec::new();
        if self.default_model().is_some() {
            sources.push((String::new(), tr("Default connection").to_owned()));
        }
        for p in panels::providers(info) {
            if p.id == "zai" {
                continue;
            }
            if panels::can_choose_models(info, &p.id) {
                sources.push((p.id, p.label));
            }
        }
        sources
    }
    pub(super) fn start_picker(&mut self) {
        if self.locked() || self.accounts.request.is_some() {
            return;
        }
        self.panel = Some(Panel::Models);
        self.accounts.models.clear();
        self.accounts.message.clear();
        self.accounts.query.clear();
        self.picker = Picker::default();
        let sources = self.model_sources();
        if sources.is_empty() {
            // A first conversation needs a connection, not a detour through
            // an empty catalog. A status refresh never starts a sign-in.
            self.accounts.filter = 0;
            self.open_accounts();
        } else if sources.len() == 1 {
            self.fetch_models(&sources[0].0);
        }
    }
    fn fetch_models(&mut self, id: &str) {
        self.accounts.models.clear();
        self.accounts.message.clear();
        self.accounts.query.clear();
        self.picker.source = Some(id.into());
        self.picker.focus = true;
        if id.is_empty() {
            self.picker.pending = self.request("models", json!({}));
        } else {
            self.accounts.provider = id.into();
            self.settings(json!({"op":"connect","provider":id}));
        }
    }
    fn select_model(&mut self, model: &str) {
        let Some(source) = self.picker.source.as_deref() else {
            return;
        };
        if self.locked()
            || self.accounts.refreshing()
            || !self
                .accounts
                .models
                .iter()
                .any(|m| m["id"] == model && m["chat"] != false)
        {
            return;
        }
        if !source.is_empty() || (!self.session.is_empty() && self.route != "Default") {
            self.settings(json!({"op":"start","provider":source,"model":model}));
        } else if self.session.is_empty() {
            self.opening = self.request("new", json!({"model":model}));
            self.carry_draft = self.opening.is_some();
            self.panel = None;
        } else {
            self.picker.switching =
                self.request("model", json!({"session_id":self.session,"model":model}));
        }
    }
    pub(super) fn model_button(&mut self, ui: &mut Ui, width: f32) {
        let t = self.theme;
        let id = if self.model.is_empty() {
            self.default_model().unwrap_or_default()
        } else {
            &self.model
        };
        let title = if id.is_empty() {
            tr("Choose a model").to_owned()
        } else {
            pretty(id)
        };
        let height = 36.;
        let font = type_scale::label_large();
        let natural = ui
            .painter()
            .layout_no_wrap(title.clone(), font.clone(), t.text)
            .size()
            .x;
        let w = (natural + 64.).min(width).max(height);
        let (r, response) = ui.allocate_exact_size(vec2(w, height), Sense::click());
        let open = self.panel == Some(Panel::Models);
        response
            .widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), &title));
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_expanded(open));
        let p = ui.painter();
        let state = design::Interaction::sample(&response, t);
        let radius = shape::button(Kind::Plain, r.height(), state.press);
        p.rect(
            r,
            radius,
            t.surface,
            Stroke::new(
                if open { 1.5_f32 } else { 1_f32 },
                if open { t.primary } else { t.outline },
            ),
            StrokeKind::Inside,
        );
        state.paint(p, r, radius, t.text, t.primary);
        let start = r.left_center();
        let show_label = w >= 84.;
        let show_mark = !show_label || w >= 112.;
        let arrow = w >= 52.;
        if show_mark {
            mark_sized(
                ui,
                t,
                id,
                if arrow {
                    start + vec2(19., 0.)
                } else {
                    r.center()
                },
                18.,
            );
        }
        if show_label {
            let inset = if show_mark { 34. } else { 12. };
            let avail = (w - inset - if arrow { 26. } else { 12. }).max(0.);
            let displayed = workspace::middle_elide(p, &title, font.clone(), avail);
            p.text(
                start + vec2(inset, 0.),
                Align2::LEFT_CENTER,
                displayed,
                font,
                t.text,
            );
        }
        if arrow {
            p.text(
                r.right_center() - vec2(14., 0.),
                Align2::CENTER_CENTER,
                ic::CARET_DOWN,
                design::symbol(15.),
                t.muted,
            );
        }
        let tip = format!(
            "{}   {}\n{}  {}",
            tr("Change model"),
            self.prefs.keys.label(keys::Action::Models),
            self.route,
            id
        );
        self.model_anchor = Some(r);
        if response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tip)
            .clicked()
        {
            if open {
                self.close_popover();
            } else {
                self.start_picker();
            }
            self.popover_toggled = true;
        }
    }
    pub(super) fn model_catalog(
        &self,
        ui: &mut Ui,
        source: &str,
        query: &str,
        recent: &[&str],
    ) -> Option<String> {
        let active = if self.session.is_empty() && source.is_empty() {
            self.default_model()
        } else {
            self.matches_provider(source).then_some(self.model.as_str())
        };
        if !source.is_empty() && source == self.accounts.provider && self.accounts.is_custom() {
            catalog::custom(
                ui,
                self.theme,
                &self.accounts.models,
                query,
                recent,
                active,
                &self.accounts.watch.added,
            )
        } else {
            catalog::show(ui, self.theme, &self.accounts.models, query, recent, active)
        }
    }

    fn matches_provider(&self, source: &str) -> bool {
        if source.starts_with("custom-") || self.custom_route.is_some() {
            return self.custom_route.as_deref() == Some(source);
        }
        catalog::same_route(&self.accounts.info, &self.route, source)
    }

    pub(super) fn model_switch_hint(&self, ui: &mut Ui, source: &str) {
        if self.session.is_empty() {
            return;
        }
        if !self.matches_provider(source) {
            panels::subtitle(
                ui,
                self.theme,
                tr("Your next message will share conversation context with this provider."),
            );
        }
        panels::subtitle(ui, self.theme, tr("The new model may need to reprocess the conversation without cached context. The first reply may take longer and cost more."));
    }

    pub(super) fn model_picker(&mut self, ui: &mut Ui, max_h: f32) {
        let t = self.theme;
        let top = ui.cursor().top();
        let sources = self.model_sources();
        if self.picker.pending.is_some()
            || self.accounts.request.is_some() && !self.accounts.refreshing()
            || self.picker.switching.is_some()
        {
            design::motion::waiting(ui, t, tr("Waiting for Kepik…"));
            return;
        }
        if !self.accounts.message.is_empty() {
            panels::subtitle(ui, t, &self.accounts.message);
        }
        let Some(source) = self.picker.source.clone() else {
            if sources.is_empty() {
                panels::subtitle(ui, t, tr("Add a connection to choose a model."));
            } else {
                panels::subtitle(ui, t, tr("Choose a connection"));
            }
            if !sources.is_empty() {
                let used = (ui.cursor().top() - top).max(0.);
                let list_h = (max_h - used - 56.).max(56.);
                ScrollArea::vertical()
                    .id_salt("connections")
                    .animated(t.motion)
                    .auto_shrink([false, true])
                    .max_height(list_h)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = shape::GAP;
                        for (i, (id, name)) in sources.iter().enumerate() {
                            let detail = if id.is_empty() {
                                self.default_model().unwrap_or_default()
                            } else {
                                ""
                            };
                            let item = preferences::Item {
                                title: name,
                                detail,
                                selected: None,
                            };
                            let response = item.show(
                                ui,
                                t,
                                (i == 0, i + 1 == sources.len()),
                                |ui, center, active| {
                                    if id.is_empty() {
                                        let font = if active {
                                            design::filled_symbol(24.)
                                        } else {
                                            design::symbol(24.)
                                        };
                                        ui.painter().text(
                                            center,
                                            Align2::CENTER_CENTER,
                                            ic::PLUGS_CONNECTED,
                                            font,
                                            t.primary,
                                        );
                                    } else {
                                        mark(ui, t, id, center);
                                    }
                                },
                            );
                            if response.clicked() {
                                self.fetch_models(id);
                            }
                        }
                    });
            }
            ui.add_space(4.);
            if panels::action(ui, t, ic::PLUS, tr("Add connection")) {
                self.open_accounts();
            }
            return;
        };
        if let Some((_, label)) = sources.iter().find(|(id, _)| id == &source) {
            panels::subtitle(ui, t, label);
        }
        self.model_switch_hint(ui, &source);
        if !source.is_empty() {
            self.catalog_refresh(ui, &source, false);
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 48. - ui.spacing().item_spacing.x).max(100.);
            let search = ui
                .allocate_ui(vec2(width, 56.), |ui| {
                    ui.set_width(width);
                    preferences::search(ui, t, &mut self.accounts.query, tr("Search models"))
                })
                .inner;
            if std::mem::take(&mut self.picker.focus) {
                search.request_focus();
            }
            if design::icon_button(
                ui,
                t,
                ic::ARROW_CLOCKWISE,
                tr("Reload"),
                Kind::Plain,
                Vec2::splat(48.),
            )
            .clicked()
            {
                if self.accounts.is_custom() && !source.is_empty() {
                    self.settings(json!({"op":"connect","provider":source,"refresh":true,"manual_reload":true}));
                } else {
                    self.fetch_models(&source);
                }
            }
        });
        let q = self.accounts.query.trim().to_lowercase();
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        let recent = recent_models(&self.sessions, &self.accounts.models, &source);
        let used = (ui.cursor().top() - top).max(0.);
        let list_h = (max_h - used - 56.).max(72.);

        let picked = ScrollArea::vertical()
            .id_salt(("catalog", &source, &q))
            .animated(t.motion)
            .max_height(list_h)
            .auto_shrink([false, true])
            .show(ui, |ui| self.model_catalog(ui, &source, &q, &recent))
            .inner;
        ui.add_space(4.);
        if panels::action(ui, t, ic::PLUS, tr("Add connection")) {
            self.open_accounts();
        }
        if let Some(model) = picked {
            self.select_model(&model);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_models_use_actual_turns_on_the_selected_provider() {
        let rows = [
            json!({"recent_models":[{"provider":"custom-a","model":"a","at":1},{"provider":"custom-b","model":"b","at":3}]}),
            json!({"recent_models":[{"provider":"custom-a","model":"c","at":2},{"provider":"custom-a","model":"c","at":4}]}),
        ];
        let catalog = [json!({"id":"a"}), json!({"id":"b"}), json!({"id":"c"})];
        assert_eq!(recent_models(&rows, &catalog, "custom-a"), ["c", "a"]);
        assert_eq!(brand("owner/kimi-k3.1-pro-long-name"), Some("kimi"));
        assert_eq!(brand("org/deepseek-v4.1-flash"), Some("deepseek"));
    }

    #[test]
    fn custom_provider_same_name_is_not_the_same_connection() {
        let ctx = Context::default();
        let (bridge, _) = crate::bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.route = "Custom · Lab".into();
        app.accounts.info = json!({"presets":[{"id":"custom-new","label":"Lab","custom":true}]});
        assert!(!app.matches_provider("custom-new"));
        app.custom_route = Some("custom-old".into());
        assert!(!app.matches_provider("custom-new"));
        assert!(app.matches_provider("custom-old"));
    }

    #[test]
    fn failed_model_creation_never_moves_the_draft_to_a_history_result() {
        for connected in [true, false] {
            let (bridge, peer) = bridge::fixture::pair();
            let ctx = Context::default();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
            app.online = true;
            app.draft = "unpublished".into();
            let scratch = app.scratch.clone();
            app.accounts.models.push(json!({"id":"chosen"}));
            app.picker.source = Some(String::new());
            let peer = connected.then_some(peer);
            app.select_model("chosen");
            let Some(mut peer) = peer else {
                assert!(app.opening.is_none() && !app.carry_draft);
                continue;
            };
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "new");
            peer.reply(id, &method, Ok(json!({})));
            app.receive(&ctx);
            assert!(!app.carry_draft && !app.send_on_attach);
            app.resume(&ctx, "somewhere", None);
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "attach");
            peer.reply(id,&method,Ok(json!({
                "session":{"session_id":"somewhere","folderless":true,"cwd":"","model":"fixture"},
                "attached":true,"running":false,"live_tail":[],"recovery_required":false,"replay":[]
            })));
            app.receive(&ctx);
            assert_eq!(app.session, "somewhere");
            assert!(app.draft.is_empty());
            assert_eq!(app.drafts[&scratch], "unpublished");
        }
    }

    #[test]
    fn paired_model_switch_keeps_the_active_conversation_and_draft() {
        for provider in ["go", "google", ""] {
            for accepted in [true, false] {
                let (bridge, mut peer) = bridge::fixture::pair();
                let ctx = Context::default();
                let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
                app.online = true;
                app.session = "s_here".into();
                app.route = "OpenAI API".into();
                app.model = "old".into();
                app.draft = "unpublished".into();
                app.accounts.models.push(json!({"id":"chosen"}));
                app.picker.source = Some(provider.into());
                app.select_model("chosen");
                let (id, method, p) = peer.next().unwrap();
                assert_eq!(method, "settings");
                assert_eq!(p["op"], "switch_model");
                assert_eq!(p["session_id"], "s_here");
                assert_eq!(p["provider"], provider);
                assert!(app.locked());
                let sid = if accepted { "s_here" } else { "s_other" };
                peer.reply(id,&method,Ok(json!({"session_id":sid,"model":"chosen","connection_name":"target","accepted":true})));
                app.receive(&ctx);
                assert_eq!(app.session, "s_here");
                assert_eq!(app.draft, "unpublished");
                assert!(app.opening.is_none() && !app.carry_draft && !app.send_on_attach);
                assert_eq!(app.model, if accepted { "chosen" } else { "old" });
                assert_eq!(app.route, if accepted { "target" } else { "OpenAI API" });
            }
        }
    }

    #[test]
    fn presentation_keeps_the_wire_id_distinct() {
        let id = "openai/gpt-5.2-codex";
        assert_eq!(pretty(id), "GPT 5.2 Codex");
        assert_eq!(brand(id), Some("openai"));
        assert_eq!(brand("unknown/experimental"), None);
        assert_eq!(pretty("claude-sonnet-4-5"), "Claude Sonnet 4.5");
        assert_eq!(
            pretty("claude-3-5-sonnet-20241022"),
            "Claude 3.5 Sonnet 20241022"
        );
        assert_eq!(pretty("gpt-4-2024-01-25"), "GPT 4 2024 01 25");
        assert_eq!(brand("google/gemini-3-pro"), Some("gemini"));
    }
    #[test]
    fn marks_are_local_and_decodable() {
        for name in [
            "claude",
            "openai",
            "gemini",
            "grok",
            "deepseek",
            "qwen",
            "meta",
            "mistral",
            "openrouter",
            "zai",
            "kimi",
            "minimax",
            "perplexity",
            "cohere",
        ] {
            let image = image::load_from_memory(mark_bytes(name).unwrap()).unwrap();
            assert!(image.width() > 0);
        }
    }
}

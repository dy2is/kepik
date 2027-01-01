//! Model names and marks are display hints only. Requests always use the exact catalog ID.
use super::*;
use design::{shape, type_scale, Kind};
mod catalog;
mod overrides;
use crate::design::icons as ic;
pub(crate) use catalog::{preview, Choice};
pub(crate) use overrides::{apply_connection_policy, Edits};

#[derive(Clone, Default)]
struct RecentModelsCache {
    key: Option<(u64, u64, String)>,
    models: Vec<String>,
}

fn sessions_hash(sessions: &[Value]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    sessions.len().hash(&mut h);
    for row in sessions {
        if let Some(history) = row["recent_models"].as_array() {
            history.len().hash(&mut h);
            for item in history {
                item["provider"].as_str().hash(&mut h);
                item["model"].as_str().hash(&mut h);
                item["at"].as_i64().hash(&mut h);
            }
        }
    }
    h.finish()
}

fn cached_recent_models(
    ctx: &Context,
    sessions: &[Value],
    catalog: &[Value],
    source: &str,
) -> Vec<String> {
    let s_hash = sessions_hash(sessions);
    let m_hash = catalog::models_hash(catalog);
    let cache_id = Id::new("kepik.recent_models_cache");
    if let Some(cached) = ctx.data(|d| {
        d.get_temp::<RecentModelsCache>(cache_id).and_then(|c| {
            c.key
                .as_ref()
                .filter(|(sh, mh, src)| *sh == s_hash && *mh == m_hash && src == source)
                .map(|_| c.models.clone())
        })
    }) {
        return cached;
    }
    let computed: Vec<String> = recent_models(sessions, catalog, source)
        .into_iter()
        .map(str::to_owned)
        .collect();
    ctx.data_mut(|d| {
        let c = d.get_temp_mut_or_default::<RecentModelsCache>(cache_id);
        c.key = Some((s_hash, m_hash, source.to_owned()));
        c.models = computed.clone();
    });
    computed
}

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
        } else if let Some(id) = self
            .source_in_use(&sources)
            .or_else(|| (sources.len() == 1).then(|| sources[0].0.clone()))
        {
            self.fetch_models(&id);
        }
    }
    /// The connection the next message goes through, if it can still be chosen.
    fn source_in_use(&self, sources: &[(String, String)]) -> Option<String> {
        sources
            .iter()
            .map(|(id, _)| id)
            .find(|id| {
                if self.session.is_empty() {
                    id.is_empty()
                } else {
                    self.matches_provider(id)
                }
            })
            .cloned()
    }
    fn fetch_models(&mut self, id: &str) {
        self.accounts.models.clear();
        self.accounts.message.clear();
        self.accounts.query.clear();
        self.picker.source = Some(id.into());
        self.picker.focus = true;
        if id.is_empty() {
            self.picker.pending = self.request("models", json!({"prefer_provider":true}));
        } else {
            self.accounts.provider = id.into();
            self.settings(json!({"op":"connect","provider":id}));
        }
    }
    fn reload_models(&mut self, source: &str) {
        if self.picker.source.as_deref() != Some(source)
            || self.picker.pending.is_some()
            || self.accounts.request.is_some()
        {
            return;
        }
        self.picker.focus = true;
        self.accounts.message.clear();
        if source.is_empty() {
            self.picker.pending = self.request(
                "models",
                json!({
                    "prefer_provider":true,"manual_reload":true
                }),
            );
        } else {
            self.settings(json!({
                "op":"connect","provider":source,"refresh":true,
                "manual_reload":true,"prefer_provider":true
            }));
        }
    }
    fn select_model(&mut self, model: &str) {
        let Some(source) = self.picker.source.as_deref() else {
            return;
        };
        if self.locked()
            || self.picker.pending.is_some()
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
            self.model_switch =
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
        let fg = if response.enabled() { t.text } else { t.muted };
        let start = r.left_center();
        let show_label = w >= 84.;
        let show_mark = !show_label || w >= 112.;
        let arrow = w >= 52.;
        if show_mark {
            mark_sized(
                ui,
                if response.enabled() {
                    t
                } else {
                    Theme { text: t.muted, ..t }
                },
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
                fg,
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
        let resp = response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tip);
        let resp = if self.conversation.busy() {
            resp.on_disabled_hover_text(tr("Wait for the reply to finish to change models"))
        } else {
            resp
        };
        if resp.clicked() {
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
    ) -> Option<Choice> {
        let active = if self.session.is_empty() && source.is_empty() {
            self.default_model()
        } else {
            self.matches_provider(source).then_some(self.model.as_str())
        };
        let custom =
            !source.is_empty() && source == self.accounts.provider && self.accounts.is_custom();
        catalog::pick(
            ui,
            self.theme,
            &self.accounts.models,
            query,
            recent,
            active,
            custom.then_some(&self.accounts.watch.added),
            (source, &self.accounts.edits),
        )
    }

    /// A phone or a second window may switch this conversation independently.
    pub(crate) fn model_frame(&mut self, value: &Value) {
        if self.session.is_empty() || value["session"] != self.session {
            return;
        }
        let Some(model) = value["model"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        if let Some(source) = value["provider"].as_str() {
            self.custom_route = source.starts_with("custom-").then(|| source.to_owned());
            self.route = value["connection_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    catalog::route_label(&self.accounts.info, source).unwrap_or(source)
                })
                .into();
            self.connection_workspace_tools = value["connection_workspace_tools"].as_bool();
        }
        self.model = model.into();
        self.switched_model_state(value);
    }

    /// The switch reply and the live frame carry the same snapshot. A second
    /// request would briefly hide the picker and discard a valid selection.
    pub(crate) fn switched_model_state(&mut self, value: &Value) {
        self.inputs = value["composer"]["inputs"].clone();
        let state = &value["reasoning"];
        if state["session_id"] == self.session
            && state["model"] == self.model
            && (value["provider"].is_null() || value["provider"] == state["provider"])
        {
            self.effort = effort::Effort::from_snapshot(state);
        } else {
            self.load_effort();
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

    pub(super) fn model_picker_height(&self) -> f32 {
        if self.picker.source.is_none() {
            let n = self.model_sources().len().max(1) as f32;
            (n * 38. + 54.).clamp(140., 360.)
        } else {
            400.
        }
    }

    pub(super) fn model_picker(&mut self, ui: &mut Ui, max_h: f32) {
        let t = self.theme;
        let top = ui.cursor().top();
        let sources = self.model_sources();
        let switching = self.model_switch.is_some()
            || self
                .accounts
                .request
                .as_ref()
                .is_some_and(|(_, op)| matches!(op.as_str(), "start" | "switch_model"));
        if self.picker.pending.is_some() && self.accounts.models.is_empty()
            || self.accounts.request.is_some() && !self.accounts.refreshing() && !switching
        {
            // The picker opens on one connection. A slow one must not hide
            // the others.
            let leave = self.picker.source.is_some() && sources.len() > 1;
            ui.horizontal(|ui| {
                if leave
                    && design::icon_button(
                        ui,
                        t,
                        ic::ARROW_LEFT,
                        tr("Back"),
                        Kind::Plain,
                        Vec2::splat(32.),
                    )
                    .clicked()
                {
                    self.back();
                }
                design::motion::waiting(ui, t, tr("Waiting for Kepik…"));
            });
            return;
        }
        let refreshing = self.picker.pending.is_some() || self.accounts.refreshing();
        if refreshing {
            ui.label(
                RichText::new(tr("Refreshing…"))
                    .font(type_scale::body_small())
                    .color(t.muted),
            );
        } else if !self.accounts.message.is_empty() {
            ui.add(
                Label::new(
                    RichText::new(&self.accounts.message)
                        .font(type_scale::body_small())
                        .color(t.muted),
                )
                .wrap(),
            );
        }
        let Some(source) = self.picker.source.clone() else {
            if sources.is_empty() {
                ui.label(
                    RichText::new(tr("Add a connection to choose a model."))
                        .font(type_scale::body_medium())
                        .color(t.muted),
                );
                return;
            }
            let current = self.source_in_use(&sources);
            let used = (ui.cursor().top() - top).max(0.);
            let list_h = (max_h - used).max(56.);
            ScrollArea::vertical()
                .id_salt("connections")
                .animated(t.motion)
                .auto_shrink([false, true])
                .max_height(list_h)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = shape::GAP;
                    let w = ui.available_width();
                    for (id, name) in &sources {
                        let (rect, r) = ui.allocate_exact_size(vec2(w, 36.), Sense::click());
                        let selected = current.as_ref() == Some(id);
                        r.widget_info(|| {
                            WidgetInfo::selected(WidgetType::Button, r.enabled(), selected, name)
                        });
                        let state = design::Interaction::sample(&r, t);
                        let radius = CornerRadius::same(shape::MEDIUM);
                        let p = ui.painter();
                        let (ink, quiet, accent) = if selected {
                            p.rect_filled(rect, radius, t.accent);
                            (t.on_accent, t.on_accent, t.on_accent)
                        } else {
                            (t.text, t.muted, t.primary)
                        };
                        state.paint(p, rect, radius, ink, accent);
                        let icon_center = rect.left_center() + vec2(18., 0.);
                        if id.is_empty() {
                            p.text(
                                icon_center,
                                Align2::CENTER_CENTER,
                                ic::PLUGS_CONNECTED,
                                design::symbol(18.),
                                accent,
                            );
                        } else {
                            let t = Theme {
                                text: ink,
                                primary: accent,
                                ..t
                            };
                            mark_sized(ui, t, id, icon_center, 18.);
                        }
                        let font = type_scale::label_large();
                        let end = if selected { 82. } else { 60. };
                        let label =
                            workspace::middle_elide(p, name, font.clone(), (w - end).max(0.));
                        if selected {
                            p.text(
                                rect.right_center() - vec2(34., 0.),
                                Align2::CENTER_CENTER,
                                ic::CHECK,
                                design::symbol(18.),
                                ink,
                            );
                        }
                        p.text(
                            rect.left_center() + vec2(36., 0.),
                            Align2::LEFT_CENTER,
                            label,
                            font,
                            ink,
                        );
                        p.text(
                            rect.right_center() - vec2(14., 0.),
                            Align2::CENTER_CENTER,
                            ic::CARET_RIGHT,
                            design::symbol(16.),
                            quiet,
                        );
                        if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            self.fetch_models(id);
                        }
                    }
                });
            return;
        };

        let nested = sources.len() > 1;
        ui.allocate_ui(vec2(ui.available_width(), 38.), |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                // Keep the list and scroll anchor in place while the daemon
                // acknowledges a choice. Only the search row becomes status.
                if switching {
                    ui.allocate_ui(vec2(ui.available_width(), 34.), |ui| {
                        ui.set_height(34.);
                        design::motion::waiting(ui, t, tr("Waiting for Kepik…"));
                    });
                    return;
                }
                if nested
                    && design::icon_button(
                        ui,
                        t,
                        ic::ARROW_LEFT,
                        tr("Back"),
                        Kind::Plain,
                        Vec2::splat(32.),
                    )
                    .clicked()
                {
                    self.back();
                }
                let search_w = (ui.available_width() - 38.).max(80.);
                let search = ui
                    .allocate_ui(vec2(search_w, 34.), |ui| {
                        compact_search(
                            ui,
                            t,
                            search_w,
                            &mut self.accounts.query,
                            tr("Search models"),
                        )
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
                    Vec2::splat(32.),
                )
                .clicked()
                {
                    self.reload_models(&source);
                }
            });
        });
        // A failed lookup says nothing about how many models exist. Keep
        // Back and Reload above, without a second, contradictory empty state.
        if self.accounts.models.is_empty() && !self.accounts.message.is_empty() {
            return;
        }
        ui.add_space(4.);
        let q = self.accounts.query.trim().to_lowercase();
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        let recent_owned =
            cached_recent_models(ui.ctx(), &self.sessions, &self.accounts.models, &source);
        let recent: Vec<&str> = recent_owned.iter().map(String::as_str).collect();
        let used = (ui.cursor().top() - top).max(0.);
        let list_h = (max_h - used).max(72.);

        if switching || refreshing {
            ui.disable();
        }
        let picked = ScrollArea::vertical()
            .id_salt(("catalog", &source, &q))
            .animated(t.motion)
            .max_height(list_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                self.compact_model_catalog(ui, &source, &q, &recent)
            })
            .inner;
        match picked {
            Some((model, false)) => self.select_model(&model),
            Some((model, true)) => self.open_model_facts(&source, &model),
            None => {}
        }
    }

    pub(super) fn model_picker_footer(
        &mut self,
        ui: &mut Ui,
        width: f32,
        height: f32,
        close_left: bool,
    ) {
        let t = self.theme;
        // The fused close target stays over the invoker. In a constrained
        // viewport the panel can open towards the left instead.
        let left = Layout::left_to_right(Align::Center);
        let right = Layout::right_to_left(Align::Center);
        let (actions, close) = if close_left {
            (right, left)
        } else {
            (left, right)
        };
        ui.allocate_ui_with_layout(vec2(width, height), actions, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                let add_label = tr("Add connection");
                let font = type_scale::label_large();
                let add_text_w = ui
                    .painter()
                    .layout_no_wrap(add_label.into(), font.clone(), t.muted)
                    .size()
                    .x;
                let add_w = (add_text_w + 34.).min((width * 0.54).max(96.));
                let (add_rect, add_resp) = ui.allocate_exact_size(vec2(add_w, 30.), Sense::click());
                add_resp.widget_info(|| {
                    WidgetInfo::labeled(WidgetType::Button, add_resp.enabled(), add_label)
                });
                let add_state = design::Interaction::sample(&add_resp, t);
                let add_radius = CornerRadius::same(shape::full(30.));
                let p = ui.painter();
                add_state.paint(p, add_rect, add_radius, t.text, t.primary);
                p.text(
                    add_rect.left_center() + vec2(12., 0.),
                    Align2::CENTER_CENTER,
                    ic::PLUS,
                    design::symbol(16.),
                    t.primary,
                );
                let add_text = design::elide(p, add_label, font.clone(), (add_w - 28.).max(0.));
                p.text(
                    add_rect.left_center() + vec2(24., 0.),
                    Align2::LEFT_CENTER,
                    add_text,
                    font.clone(),
                    t.muted,
                );
                if add_resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    self.cancel_picker_requests();
                    self.picker = Picker::default();
                    self.open_accounts();
                }

                ui.with_layout(close, |ui| {
                    let active_id = if self.model.is_empty() {
                        self.default_model().unwrap_or_default()
                    } else {
                        &self.model
                    };
                    let pill_label = if active_id.is_empty() {
                        tr("Model").to_owned()
                    } else {
                        pretty(active_id)
                    };
                    let text_w = ui
                        .painter()
                        .layout_no_wrap(pill_label.clone(), font.clone(), t.primary)
                        .size()
                        .x;
                    let max_pill_w = ui.available_width().max(64.);
                    let has_mark = !active_id.is_empty() && max_pill_w >= 88.;
                    let lead = if has_mark { 24. } else { 10. };
                    // The initial "Choose a model" trigger is wider than its
                    // compact footer label. Keep the same center clickable.
                    let trigger_w = self.model_anchor.map_or(0., |r| r.width());
                    let pill_w = (text_w + lead + 24.).max(trigger_w).clamp(64., max_pill_w);
                    let (pill_rect, pill_resp) =
                        ui.allocate_exact_size(vec2(pill_w, 30.), Sense::click());
                    pill_resp.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, pill_resp.enabled(), tr("Close"))
                    });
                    let pill_state = design::Interaction::sample(&pill_resp, t);
                    let pill_radius = CornerRadius::same(shape::full(30.));
                    let p = ui.painter();
                    p.rect(
                        pill_rect,
                        pill_radius,
                        t.container,
                        Stroke::new(1_f32, t.primary.gamma_multiply(0.55)),
                        StrokeKind::Inside,
                    );
                    pill_state.paint(p, pill_rect, pill_radius, t.primary, t.primary);
                    if has_mark {
                        mark_sized(
                            ui,
                            t,
                            active_id,
                            pill_rect.left_center() + vec2(14., 0.),
                            15.,
                        );
                    }
                    let shown = workspace::middle_elide(
                        p,
                        &pill_label,
                        font.clone(),
                        (pill_w - lead - 24.).max(0.),
                    );
                    p.text(
                        pill_rect.left_center() + vec2(lead, 0.),
                        Align2::LEFT_CENTER,
                        shown,
                        font,
                        t.text,
                    );
                    design::motion::chevron(
                        p,
                        pill_rect.right_center() - vec2(12., 0.),
                        -1.0,
                        t.primary,
                    );
                    if pill_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(tr("Close"))
                        .clicked()
                    {
                        self.close_popover();
                    }
                });
            });
        });
    }

    /// The model, and whether to open its details instead of using it.
    fn compact_model_catalog(
        &self,
        ui: &mut Ui,
        source: &str,
        query: &str,
        recent: &[&str],
    ) -> Option<(String, bool)> {
        let active = if self.session.is_empty() && source.is_empty() {
            self.default_model()
        } else {
            self.matches_provider(source).then_some(self.model.as_str())
        };
        let is_custom =
            !source.is_empty() && source == self.accounts.provider && self.accounts.is_custom();

        let index = catalog::cached_index(ui.ctx(), &self.accounts.models, query, recent);
        let t = self.theme;
        if index.recent.is_empty() && index.others.is_empty() {
            ui.add_space(8.);
            ui.label(
                RichText::new(if self.accounts.models.is_empty() {
                    tr("No models available.")
                } else {
                    tr("No matches. Try a shorter name.")
                })
                .font(type_scale::body_medium())
                .color(t.muted),
            );
            return None;
        }

        let mut picked = None;
        for (heading, entries) in [(tr("Recent"), &index.recent), (tr("All"), &index.others)] {
            if entries.is_empty() {
                continue;
            }
            if query.is_empty() {
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    ui.add_space(8.);
                    ui.label(
                        RichText::new(heading.to_uppercase())
                            .font(FontId::proportional(11.))
                            .color(t.muted),
                    );
                });
            }
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = shape::GAP;
                let w = ui.available_width();
                for &item_idx in entries {
                    let model = &index.items[item_idx];
                    let data = &self.accounts.models[model.index];
                    let open = ui.make_persistent_id(("compact-details", model.id.as_str()));
                    let expanded = ui.data(|d| d.get_temp::<bool>(open).unwrap_or_default());
                    let body_id = open.with("body");
                    let body_mounted =
                        design::motion::Presence::is_mounted(ui.ctx(), body_id.with("presence"));
                    if !expanded && !body_mounted {
                        let size = vec2(w, 36.);
                        let cell = Rect::from_min_size(ui.next_widget_position(), size);
                        if !ui.clip_rect().expand(100.).intersects(cell) {
                            ui.allocate_space(size);
                            continue;
                        }
                    }
                    let selected = active == Some(model.id.as_str());
                    let disabled_chat = model.disabled_chat;
                    let title = if is_custom && self.accounts.watch.added.contains(&model.id) {
                        format!("{} · {}", tr("New"), model.title)
                    } else {
                        model.title.clone()
                    };
                    let row_w = (w - 30.).max(80.);
                    let (ink, fill, icon_theme) = if selected {
                        (
                            t.on_accent,
                            t.accent,
                            Theme {
                                text: t.on_accent,
                                ..t
                            },
                        )
                    } else if disabled_chat {
                        (t.muted, Color32::TRANSPARENT, Theme { text: t.muted, ..t })
                    } else {
                        (t.text, Color32::TRANSPARENT, t)
                    };
                    let mut row_hovered = false;
                    let mut toggle_info = false;
                    ui.push_id(model.id.as_str(), |ui| {
                        let row_resp = ui
                            .horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.;
                                let (rect, r) =
                                    ui.allocate_exact_size(vec2(row_w, 36.), Sense::click());
                                r.widget_info(|| {
                                    WidgetInfo::selected(
                                        WidgetType::RadioButton,
                                        r.enabled(),
                                        selected,
                                        &title,
                                    )
                                });
                                let state = design::Interaction::sample(&r, t);
                                let radius = CornerRadius::same(shape::MEDIUM);
                                let p = ui.painter();
                                if fill != Color32::TRANSPARENT {
                                    p.rect_filled(rect, radius, fill);
                                }
                                state.paint(
                                    p,
                                    rect,
                                    radius,
                                    ink,
                                    if selected { ink } else { t.primary },
                                );
                                mark_sized(
                                    ui,
                                    icon_theme,
                                    &model.id,
                                    rect.left_center() + vec2(17., 0.),
                                    18.,
                                );
                                let check_w = if selected { 24. } else { 8. };
                                let font = if selected {
                                    type_scale::emphasized(type_scale::label_large())
                                } else {
                                    type_scale::label_large()
                                };
                                let shown = workspace::middle_elide(
                                    p,
                                    &title,
                                    font.clone(),
                                    (row_w - 34. - check_w).max(0.),
                                );
                                p.text(
                                    rect.left_center() + vec2(34., 0.),
                                    Align2::LEFT_CENTER,
                                    shown,
                                    font,
                                    ink,
                                );
                                if selected {
                                    p.text(
                                        rect.right_center() - vec2(14., 0.),
                                        Align2::CENTER_CENTER,
                                        ic::CHECK,
                                        design::symbol(16.),
                                        ink,
                                    );
                                }
                                row_hovered = r.hovered();
                                let r = r
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(&model.id);
                                if r.clicked() {
                                    if disabled_chat {
                                        toggle_info = true;
                                    } else {
                                        picked = Some((model.id.clone(), false));
                                    }
                                }
                                {
                                    let (info_rect, info_btn) =
                                        ui.allocate_exact_size(vec2(28., 36.), Sense::click());
                                    let info_label =
                                        format!("{} · {}", tr("Model details"), model.id);
                                    info_btn.widget_info(|| {
                                        WidgetInfo::labeled(
                                            WidgetType::Button,
                                            info_btn.enabled(),
                                            &info_label,
                                        )
                                    });
                                    ui.ctx().accesskit_node_builder(info_btn.id, |node| {
                                        node.set_expanded(expanded)
                                    });
                                    if info_btn.clicked() {
                                        toggle_info = true;
                                    }
                                    let info_visible = row_hovered
                                        || info_btn.hovered()
                                        || info_btn.has_focus()
                                        || expanded;
                                    let info_alpha = design::motion::Spring::FastEffects.sample(
                                        ui.ctx(),
                                        open.with("info-alpha"),
                                        info_visible,
                                        t.motion,
                                    );
                                    if info_alpha > 0.01 {
                                        let btn_ink = (if expanded { t.primary } else { t.muted })
                                            .gamma_multiply(info_alpha);
                                        let btn_state = design::Interaction::sample(&info_btn, t);
                                        btn_state.paint(
                                            ui.painter(),
                                            info_rect.shrink2(vec2(0., 4.)),
                                            CornerRadius::same(14),
                                            btn_ink,
                                            t.primary.gamma_multiply(info_alpha),
                                        );
                                        let turn = design::motion::Spring::FastSpatial.sample(
                                            ui.ctx(),
                                            open.with("turn"),
                                            expanded,
                                            t.motion,
                                        );
                                        design::motion::chevron(
                                            ui.painter(),
                                            info_rect.center(),
                                            turn,
                                            btn_ink,
                                        );
                                    }
                                    info_btn
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text(info_label);
                                }
                            })
                            .response;
                        let _ = row_resp;
                        let expanded = if toggle_info {
                            ui.data_mut(|d| d.insert_temp(open, !expanded));
                            !expanded
                        } else {
                            expanded
                        };
                        design::motion::collapsible(ui, body_id, expanded, t.motion, |ui| {
                            let mut meta = Vec::new();
                            if disabled_chat {
                                meta.push(tr("Not a text chat model").to_owned());
                            }
                            if let Some(ctx_len) = data["context_length"].as_u64() {
                                meta.push(format!("{} {ctx_len}", tr("Context")));
                            }
                            for (field, label) in catalog::FLAGS {
                                if data[field] == true {
                                    meta.push(tr(label).to_owned());
                                }
                            }
                            if meta.is_empty() {
                                meta.push(tr("Capabilities unknown").to_owned());
                            }
                            Frame::NONE
                                .fill(t.container)
                                .corner_radius(shape::MEDIUM)
                                .inner_margin(Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.set_width((w - 20.).max(40.));
                                    ui.add(
                                        Label::new(
                                            RichText::new(&model.id)
                                                .font(type_scale::label_medium())
                                                .color(t.text),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                    ui.add(
                                        Label::new(
                                            RichText::new(meta.join(" · "))
                                                .font(type_scale::body_small())
                                                .color(t.muted),
                                        )
                                        .wrap(),
                                    );
                                    if design::control(
                                        ui,
                                        t,
                                        ic::SLIDERS_HORIZONTAL,
                                        tr("Change capabilities"),
                                        Kind::Tonal,
                                        vec2(ui.available_width(), 40.),
                                    )
                                    .clicked()
                                    {
                                        picked = Some((model.id.clone(), true));
                                    }
                                });
                        });
                    });
                }
            });
        }
        picked
    }
}

fn compact_search(ui: &mut Ui, t: Theme, width: f32, query: &mut String, hint: &str) -> Response {
    let field = Frame::NONE
        .fill(t.high)
        .corner_radius(shape::full(34.))
        .inner_margin(Margin::symmetric(6, 0))
        .show(ui, |ui| {
            ui.set_width((width - 12.).max(1.));
            ui.set_height(34.);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                let (leading, _) = ui.allocate_exact_size(vec2(26., 34.), Sense::hover());
                ui.painter().text(
                    leading.center(),
                    Align2::CENTER_CENTER,
                    ic::SEARCH,
                    design::symbol(16.),
                    t.muted,
                );
                let clear_w = if query.is_empty() { 4. } else { 28. };
                let text_w = (ui.available_width() - clear_w).max(1.);
                let mut edit = ui.add(
                    TextEdit::singleline(query)
                        .frame(false)
                        .font(type_scale::body_medium())
                        .margin(0)
                        .vertical_align(Align::Center)
                        .min_size(vec2(text_w, 34.))
                        .desired_width(text_w)
                        .hint_text(RichText::new(hint).color(t.muted)),
                );
                if !query.is_empty()
                    && design::icon_button(
                        ui,
                        t,
                        ic::X,
                        tr("Clear search"),
                        Kind::Plain,
                        Vec2::splat(26.),
                    )
                    .clicked()
                {
                    query.clear();
                    edit.mark_changed();
                    edit.request_focus();
                }
                edit
            })
            .inner
        });
    if field.inner.has_focus() {
        ui.painter().rect_stroke(
            field.response.rect.shrink(1.),
            shape::full(34.),
            Stroke::new(2_f32, t.primary),
            StrokeKind::Inside,
        );
    }
    field.inner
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
    fn default_picker_prefers_the_provider_catalog_on_open_and_reload() {
        let ctx = Context::default();
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
        app.start_picker();
        for reload in [false, true] {
            if reload {
                app.reload_models("");
            }
            let (id, method, params) = peer.next().unwrap();
            assert_eq!(method, "models");
            assert_eq!(params["prefer_provider"], true);
            assert_eq!(params["manual_reload"] == true, reload);
            peer.reply(id, &method, Ok(json!({"models":[{"id":"chosen"}]})));
            app.receive(&ctx);
            assert_eq!(app.accounts.models[0]["id"], "chosen");
        }
    }

    #[test]
    fn picker_opens_on_the_connection_in_use_and_keeps_the_list_one_step_back() {
        let ctx = Context::default();
        design::fonts(&ctx);
        ctx.enable_accesskit();
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.theme.motion = false;
        app.accounts.info = json!({
            "default_available":true,"default_model":"chosen","keys":["google"],
            "presets":[{"id":"custom-lab","label":"Lab","origin":"fixture","custom":true,"anonymous":true}]
        });
        for (session, custom, route, source, name) in [
            ("", None, "Default", "", tr("Default connection")),
            ("here", None, "Default", "", tr("Default connection")),
            (
                "here",
                Some("custom-lab"),
                "Custom · Lab",
                "custom-lab",
                "Lab",
            ),
            ("here", None, "Gemini API (text)", "google", "Gemini API"),
            ("here", None, "Gemini API", "google", "Gemini API"),
        ] {
            app.session = session.into();
            app.custom_route = custom.map(str::to_owned);
            app.route = route.into();
            app.start_picker();
            assert_eq!(app.picker.source.as_deref(), Some(source));
            let (_, method, params) = peer.next().expect("load the models at once");
            if source.is_empty() {
                assert_eq!(method, "models");
            } else {
                assert_eq!(params, json!({"op":"connect","provider":source}));
            }
            let mut draw = || {
                ctx.run(Default::default(), |ctx| {
                    CentralPanel::default().show(ctx, |ui| app.model_picker(ui, 360.));
                })
            };
            // A slow connection still leaves a way to the other ones.
            let out = draw();
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            assert!(nodes.iter().any(|(_, n)| n.label() == Some(tr("Back"))));
            app.back();
            assert!(app.panel == Some(Panel::Models) && app.picker.source.is_none());
            while peer.next().is_some() {}
            let out = ctx.run(Default::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| app.model_picker(ui, 360.));
            });
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            let marked: Vec<_> = nodes
                .iter()
                .filter(|(_, n)| n.toggled() == Some(egui::accesskit::Toggled::True))
                .filter_map(|(_, n)| n.label())
                .collect();
            assert_eq!(marked.len(), 1, "{marked:?}");
            assert!(marked[0].starts_with(name), "{marked:?}");
        }
    }

    #[test]
    fn picker_labels_initial_stale_models_and_isolates_a_late_provider_error() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.session = "here".into();
        app.model = "current".into();
        app.draft = "unsent".into();
        app.accounts.info = json!({"presets":[
            {"id":"custom-one","label":"First","origin":"fixture-one","custom":true,"anonymous":true},
            {"id":"custom-two","label":"Second","origin":"fixture-two","custom":true,"anonymous":true}
        ]});
        app.start_picker();
        assert!(peer.next().is_none());
        app.fetch_models("custom-one");
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(params, json!({"op":"connect","provider":"custom-one"}));
        let previous = json!({"id":"shared","context_length":4096,"vision":true});
        peer.reply(
            id,
            &method,
            Ok(json!({"models":[previous],"stale":true,"partial":true})),
        );
        app.receive(&ctx);
        assert_eq!(app.accounts.models, [previous]);
        let out = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(344.);
                app.model_picker(ui, 360.);
            });
        });
        let stale = tr("Refresh failed. Showing the previous catalog.");
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape, Shape::Text(txt) if txt.galley.job.text == stale
        )));

        app.reload_models("custom-one");
        let (old, _, _) = peer.next().unwrap();
        app.back();
        let (cancel, _, params) = peer.next().unwrap();
        assert_eq!(params, json!({"op":"cancel_pending","request_id":old}));
        app.fetch_models("custom-two");
        let (new, method, params) = peer.next().unwrap();
        assert_eq!(params["provider"], "custom-two");
        let fresh = json!({"id":"shared","context_length":8192,"vision":false});
        peer.reply(
            old,
            &method,
            Err("Account changed. Load models again.".into()),
        );
        peer.reply(cancel, &method, Ok(json!({})));
        app.receive(&ctx);
        assert!(app.accounts.models.is_empty() && app.accounts.message.is_empty());
        peer.reply(new, &method, Ok(json!({"models":[fresh]})));
        app.receive(&ctx);
        assert_eq!(app.accounts.models, [fresh]);
        assert!(app.accounts.message.is_empty() && app.error.is_empty());
        assert_eq!(app.picker.source.as_deref(), Some("custom-two"));
        assert_eq!(app.session, "here");
        assert_eq!(app.model, "current");
        assert_eq!(app.draft, "unsent");
        app.select_model("shared");
        let (_, _, choice) = peer.next().unwrap();
        assert_eq!(
            choice,
            json!({"op":"switch_model","provider":"custom-two","model":"shared","session_id":"here"})
        );
        assert!(peer.next().is_none());
    }

    #[test]
    fn picker_reload_keeps_filter_and_only_displays_a_confirmed_stale_list() {
        for source in ["", "compatible", "custom-lab"] {
            let ctx = Context::default();
            design::fonts(&ctx);
            let (bridge, mut peer) = bridge::fixture::pair();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
            app.online = true;
            app.panel = Some(Panel::Models);
            app.picker.source = Some(source.into());
            app.accounts.provider = source.into();
            app.accounts.models = vec![json!({"id":"previous"})];
            app.accounts.query = "prev".into();
            app.reload_models(source);
            app.reload_models(source);
            app.select_model("previous");
            let (id, method, params) = peer.next().unwrap();
            assert!(peer.next().is_none());
            assert_eq!(params["manual_reload"], true);
            assert_eq!(params["prefer_provider"], true);
            if !source.is_empty() {
                assert_eq!(params["provider"], source);
                assert_eq!(params["refresh"], true);
            }
            peer.reply(
                id,
                &method,
                Ok(json!({"stale":true,"models":[{"id":"previous"}]})),
            );
            app.receive(&ctx);
            assert_eq!(app.accounts.query, "prev");
            assert!(app.picker.focus);
            assert_eq!(app.accounts.models[0]["id"], "previous");
            let output = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| app.model_picker(ui, 360.));
            });
            let stale = tr("Refresh failed. Showing the previous catalog.");
            assert!(output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(txt) if txt.galley.job.text == stale)));
            app.reload_models(source);
            let (id, method, _) = peer.next().unwrap();
            peer.reply(
                id,
                &method,
                Err("Account changed. Load models again.".into()),
            );
            app.receive(&ctx);
            assert!(app.accounts.models.is_empty());
            assert_eq!(
                app.accounts.message,
                tr("Account changed. Load models again.")
            );
            assert_eq!(app.accounts.query, "prev");
            for result in [
                // Expired previous catalog on a daemon using the old diagnostic.
                Err("Refresh failed. Showing the previous catalog.".into()),
                Ok(json!({"stale":true,"models":[]})),
            ] {
                app.reload_models(source);
                let (id, method, _) = peer.next().unwrap();
                peer.reply(id, &method, result);
                app.receive(&ctx);
                assert!(app.accounts.models.is_empty());
                assert_eq!(app.accounts.message, tr("Refresh failed. Try again."));
            }
        }
    }

    #[test]
    fn picker_discloses_partial_details_until_the_next_complete_refresh() {
        let ctx = Context::default();
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.panel = Some(Panel::Models);
        app.picker.source = Some("custom-lab".into());
        app.accounts.provider = "custom-lab".into();
        app.accounts.query = "chat".into();
        for partial in [true, false] {
            app.reload_models("custom-lab");
            let (id, method, _) = peer.next().unwrap();
            peer.reply(
                id,
                &method,
                Ok(json!({"partial":partial,"models":[{"id":"chat"}]})),
            );
            app.receive(&ctx);
            assert_eq!(app.accounts.query, "chat");
            assert_eq!(app.accounts.models[0]["id"], "chat");
            let expected = if partial {
                tr("Incomplete catalog. Some details or models may be missing.")
            } else {
                ""
            };
            assert_eq!(app.accounts.message, expected);
        }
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
    fn admin_model_picker_retries_refreshes_and_switches_in_the_current_chat() {
        let (bridge, mut peer) = bridge::fixture::pair();
        let ctx = Context::default();
        design::fonts(&ctx);
        let project = Some(PathBuf::from("Project"));
        let mut app = Desktop::with_bridge(&ctx, project.clone(), bridge, Preferences::default());
        app.online = true;
        app.accept_snapshot(
            &json!({
                "session":{"session_id":"here","cwd":"Project","folderless":false,"model":"old"},
                "permissions":{"mode":"full_access","administrator":true},
                "attached":true,"running":false,"live_tail":[],"replay":[],"queue":[],"pending_gates":[]
            }),
            project,
            false,
        );
        app.elevation.bind("here");
        app.draft = "unsent".into();
        app.accounts.info = json!({"presets":[{
            "id":"custom-lab","label":"Lab","origin":"fixture","custom":true,"anonymous":true
        }]});
        app.start_picker();
        let (id, method, catalog) = peer.next().unwrap();
        assert_eq!(method, "settings");
        assert_eq!(catalog, json!({"op":"connect","provider":"custom-lab"}));
        app.back();
        let (cancel, method, request) = peer.next().unwrap();
        assert_eq!(method, "settings");
        assert_eq!(request, json!({"op":"cancel_pending","request_id":id}));
        app.start_picker();
        let (next, method, request) = peer.next().unwrap();
        assert_eq!(request, catalog);
        peer.reply(id, &method, Ok(json!({"models":[{"id":"stale"}]})));
        peer.reply(cancel, &method, Ok(json!({})));
        peer.reply(next, &method, Err("Catalog failed.".into()));
        app.receive(&ctx);
        assert!(app.accounts.models.is_empty());
        let output = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(344.);
                app.model_picker(ui, 360.);
            });
        });
        let visible = |label: &str| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(txt) if txt.galley.job.text == label))
        };
        assert!(visible("Catalog failed.") && visible(ic::ARROW_CLOCKWISE));
        assert!(!visible(tr("No models available.")));

        app.reload_models("custom-lab");
        let (retry, method, request) = peer.next().unwrap();
        assert_eq!(request["provider"], catalog["provider"]);
        assert_eq!(request["manual_reload"], true);
        peer.reply(retry, &method, Ok(json!({"models":[{"id":"old"}]})));
        app.receive(&ctx);
        assert!(app.accounts.message.is_empty());
        app.reload_models("custom-lab");
        let (refresh, method, request) = peer.next().unwrap();
        assert_eq!(request["provider"], "custom-lab");
        assert_eq!(request["op"], "connect");
        assert_eq!(request["refresh"], true);
        assert_eq!(request["manual_reload"], true);
        peer.reply(refresh, &method, Ok(json!({"models":[{"id":"new"}]})));
        app.receive(&ctx);
        app.select_model("new");
        let (choice, method, request) = peer.next().unwrap();
        assert_eq!(method, "settings");
        assert_eq!(
            request,
            json!({"op":"switch_model","provider":"custom-lab","session_id":"here","model":"new"})
        );
        peer.reply(
            choice,
            &method,
            Ok(json!({"accepted":true,"session_id":"here","model":"new",
                      "connection_name":"Custom · Lab","custom_provider_id":"custom-lab"})),
        );
        app.receive(&ctx);
        assert!(app.admin_active());
        assert_eq!(app.session, "here");
        assert_eq!(app.draft, "unsent");
        assert_eq!(app.model, "new");
        assert_eq!(app.panel, None);
        let (_, method, request) = peer.next().unwrap();
        assert_eq!(method, "reasoning");
        assert_eq!(request["session_id"], "here");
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

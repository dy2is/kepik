//! Model names and marks are display hints only. Requests always use the exact catalog ID.
use super::*;
use design::{bold, control, elide, Kind};
use egui_phosphor::regular as ic;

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
pub(super) fn mark(ui: &Ui, t: Theme, id: &str, center: Pos2) {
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
            Rect::from_center_size(center, Vec2::splat(21.)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            color,
        );
    } else {
        p.text(
            center,
            Align2::CENTER_CENTER,
            ic::CPU,
            design::symbol(21.),
            t.primary,
        );
    }
}

#[derive(Default)]
pub(super) struct Picker {
    pub pending: Option<u64>,
    pub switching: Option<u64>,
    pub source: Option<String>,
    focus: bool,
}
impl Desktop {
    fn model_sources(&self) -> Vec<(String, String)> {
        let info = &self.accounts.info;
        let mut sources = Vec::new();
        if self.default_model().is_some() {
            sources.push((String::new(), tr("Default connection").to_owned()));
        }
        for p in panels::providers(info) {
            if p.id == "zai" {
                continue;
            }
            if (p.id == "chatgpt" && info["connected"] == true)
                || (p.id == "openrouter" && info["router"] == true)
                || panels::has(info, "keys", &p.id)
            {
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
        if sources.len() == 1 {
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
        if self.locked() || !self.accounts.models.iter().any(|m| m["id"] == model) {
            return;
        }
        if !source.is_empty() {
            self.settings(json!({"op":"start","provider":source,"model":model}));
        } else if self.session.is_empty() || self.route != "Default" {
            self.carry_draft = true;
            self.opening = self.request("new", json!({"model":model}));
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
        let font = bold(14.);
        let w = (ui
            .painter()
            .layout_no_wrap(title.clone(), font.clone(), t.text)
            .size()
            .x
            + 84.)
            .min(width)
            .max(85.);
        let (r, response) = ui.allocate_exact_size(vec2(w, 42.), Sense::click());
        response
            .widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), &title));
        let p = ui.painter();
        let active = response.hovered() || response.has_focus();
        p.rect_filled(
            r,
            if response.is_pointer_button_down_on() {
                12
            } else {
                21
            },
            if active { t.high } else { t.surface },
        );
        let start = r.left_center();
        mark(ui, t, id, start + vec2(21., 0.));
        p.text(
            start + vec2(39., 0.),
            Align2::LEFT_CENTER,
            elide(p, &title, font.clone(), w - 72.),
            font,
            t.text,
        );
        p.text(
            r.right_center() - vec2(17., 0.),
            Align2::CENTER_CENTER,
            ic::CARET_DOWN,
            design::symbol(15.),
            t.muted,
        );
        let tip = format!(
            "{}   {}\n{}  {}",
            tr("Change model"),
            self.prefs.keys.label(keys::Action::Models),
            self.route,
            id
        );
        if response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tip)
            .clicked()
        {
            self.start_picker();
        }
    }
    pub(super) fn model_picker(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let sources = self.model_sources();
        if self.picker.pending.is_some()
            || self.accounts.request.is_some()
            || self.picker.switching.is_some()
        {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Waiting for Kepik…"));
            });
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
            ScrollArea::vertical()
                .max_height((ui.available_height() - 65.).max(60.))
                .show(ui, |ui| {
                    for (id, name) in &sources {
                        if control(
                            ui,
                            t,
                            ic::PLUGS_CONNECTED,
                            name,
                            Kind::Plain,
                            vec2(ui.available_width(), 45.),
                        )
                        .clicked()
                        {
                            self.fetch_models(id);
                        }
                    }
                });
            if panels::action(ui, t, ic::PLUS, tr("Add connection")) {
                self.open_accounts();
            }
            return;
        };
        if let Some((_, label)) = sources.iter().find(|(id, _)| id == &source) {
            panels::subtitle(ui, t, label);
        }
        if !source.is_empty() || (!self.session.is_empty() && self.route != "Default") {
            panels::subtitle(ui, t, tr("Starts a new conversation and keeps your draft."));
        }
        ui.horizontal(|ui| {
            let search = ui.add(
                TextEdit::singleline(&mut self.accounts.query)
                    .hint_text(tr("Search models"))
                    .desired_width((ui.available_width() - 90.).max(68.))
                    .margin(Margin::symmetric(12, 9)),
            );
            if std::mem::take(&mut self.picker.focus) {
                search.request_focus();
            }
            if design::icon(ui, t, ic::ARROW_CLOCKWISE, tr("Reload")).clicked() {
                self.fetch_models(&source);
            }
        });
        let q = self.accounts.query.trim().to_lowercase();
        let mut picked = None;
        let mut recent = Vec::new();
        for session in &self.sessions {
            if let Some(id) = session["model"].as_str() {
                if !recent.contains(&id) && self.accounts.models.iter().any(|m| m["id"] == id) {
                    recent.push(id);
                }
                if recent.len() >= 3 {
                    break;
                }
            }
        }
        let mut count = 0;
        ScrollArea::vertical()
            .id_salt(("catalog", &source, &q))
            .max_height(ui.available_height())
            .show(ui, |ui| {
                for section in [true, false] {
                    if section && (!q.is_empty() || recent.is_empty()) {
                        continue;
                    }
                    if !self.accounts.models.is_empty() {
                        panels::subtitle(
                            ui,
                            t,
                            if section {
                                tr("Recent")
                            } else {
                                tr("All models")
                            },
                        );
                    }
                    for m in &self.accounts.models {
                        let Some(id) = m["id"].as_str() else { continue };
                        if section && !recent.contains(&id) {
                            continue;
                        }
                        let name = m["label"]
                            .as_str()
                            .filter(|s| !s.is_empty() && *s != id)
                            .map(str::to_owned)
                            .unwrap_or_else(|| pretty(id));
                        if !q.is_empty() && !format!("{name} {id}").to_lowercase().contains(&q) {
                            continue;
                        }
                        count += 1;
                        let (r, response) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 55.), Sense::click());
                        if ui.is_rect_visible(r) {
                            response.widget_info(|| {
                                WidgetInfo::labeled(WidgetType::Button, true, &name)
                            });
                            let p = ui.painter();
                            if response.hovered() || response.has_focus() {
                                p.rect_filled(r, 15, t.container);
                            }
                            mark(ui, t, id, r.left_center() + vec2(21., 0.));
                            for (text, font, y, ink) in [
                                (&*name, bold(15.), 16., t.text),
                                (id, FontId::proportional(13.), 37., t.muted),
                            ] {
                                p.text(
                                    r.min + vec2(44., y),
                                    Align2::LEFT_CENTER,
                                    elide(p, text, font.clone(), r.width() - 60.),
                                    font,
                                    ink,
                                );
                            }
                        }
                        if response
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(id)
                            .clicked()
                        {
                            picked = Some(id.to_owned());
                        }
                    }
                }
                if count == 0 {
                    ui.label(if self.accounts.models.is_empty() {
                        tr("No models available.")
                    } else {
                        tr("No matches. Try a shorter name.")
                    });
                }
            });
        if let Some(model) = picked {
            self.select_model(&model);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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

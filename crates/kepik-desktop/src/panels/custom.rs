//! The paired daemon owns the endpoint, credentials and catalog. Only a
//! visible, focused model list requests refreshes. There is no polling task.
use super::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(60);

pub(super) fn definition<'a>(info: &'a Value, id: &str) -> Option<&'a Value> {
    info["presets"]
        .as_array()?
        .iter()
        .find(|p| p["id"] == id && p["custom"] == true)
}

#[derive(Default)]
pub(crate) struct CatalogWatch {
    last: Option<Instant>,
    stale: bool,
    partial: bool,
    pub(crate) added: BTreeSet<String>,
}

impl CatalogWatch {
    pub(crate) fn loaded(&mut self, refresh: bool, partial: bool, old: &[Value], new: &[Value]) {
        self.last = Some(Instant::now());
        self.stale = false;
        self.partial = partial;
        if !refresh {
            self.added.clear();
        } else if !partial {
            let previous: BTreeSet<_> = old.iter().filter_map(|m| m["id"].as_str()).collect();
            let now: BTreeSet<_> = new.iter().filter_map(|m| m["id"].as_str()).collect();
            self.added.retain(|id| now.contains(id.as_str()));
            self.added
                .extend(now.difference(&previous).map(|id| id.to_string()));
        }
    }

    pub(crate) fn failed(&mut self) {
        self.last = Some(Instant::now());
        self.stale = true;
    }

    fn delay(&self, now: Instant) -> Option<Duration> {
        self.last
            .map(|last| REFRESH.saturating_sub(now.saturating_duration_since(last)))
    }
}

#[derive(Default)]
pub(crate) struct ProviderDraft {
    label: String,
    base: String,
    key: String,
    source: u8,
    manual: String,
    original: Option<Value>,
    review: Option<Value>,
    /// A save was on its way when the connection was replaced.
    saving: bool,
    /// The answer to a save was lost. The provider may exist already.
    pub(super) save_lost: bool,
    hidden: BTreeSet<String>,
    edits: models::Edits,
    edited_service: Option<(String, u8)>,
    query: String,
}

impl ProviderDraft {
    pub(super) fn edit(row: &Value) -> Self {
        Self {
            label: row["label"].as_str().unwrap_or_default().into(),
            base: row["origin"].as_str().unwrap_or_default().into(),
            source: match row["source"].as_str() {
                Some("ollama") => 1,
                Some("lmstudio") => 2,
                _ => 0,
            },
            manual: row["manual"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            original: Some(row.clone()),
            ..Default::default()
        }
    }

    /// Drop the key and the preview that used it. Says which ones existed.
    pub(super) fn forget_key(&mut self, saving: bool) -> (bool, bool) {
        self.saving = saving;
        (
            !std::mem::take(&mut self.key).is_empty(),
            self.review.take().is_some(),
        )
    }

    fn format(&self) -> &'static str {
        match self.source {
            1 => "ollama",
            2 => "lmstudio",
            _ => "standard",
        }
    }

    fn same_address(&self) -> bool {
        self.original.as_ref().is_some_and(|p| {
            p["origin"] == self.base.trim().trim_end_matches('/') && p["source"] == self.format()
        })
    }

    fn preview_request(&self) -> Value {
        let manual: Vec<_> = self
            .manual
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        // An empty name must not silently disable preview: derive one
        // from the server host so the URL + key alone are enough.
        let label = self.label.trim();
        let label = if label.is_empty() {
            self.base
                .trim()
                .split("://")
                .nth(1)
                .unwrap_or("")
                .split('/')
                .next()
                .filter(|host| !host.is_empty())
                .unwrap_or("My server")
                .chars()
                .take(60)
                .collect::<String>()
        } else {
            label.to_owned()
        };
        let mut p = json!({"op":"preview_provider","label":label,
            "base_url":self.base.trim(),"source":self.format(),"manual":manual});
        if let Some(old) = &self.original {
            p["provider"] = old["id"].clone();
            p["revision"] = old["revision"].clone();
        }
        if !self.same_address() && !self.key.trim().is_empty() {
            p["key"] = json!(self.key.trim());
        }
        p
    }

    fn save_request(&self) -> Option<Value> {
        let review = self.review.as_ref()?;
        let mut p = json!({"op":"save_provider","preview_id":review["preview_id"].as_str()?,"replace":review["replace"]==true});
        if !self.hidden.is_empty()
            || review["hidden"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty())
        {
            p["hidden"] = json!(self.hidden);
        }
        if let Some(overrides) = self.edits.for_provider(&review["preview_models"]) {
            p["overrides"] = overrides;
        }
        if !self.same_address() && !self.key.trim().is_empty() {
            p["key"] = json!(self.key.trim());
        }
        Some(p)
    }

    pub(super) fn leave_preview(&mut self) -> bool {
        self.query.clear();
        self.review.take().is_some()
    }

    fn field(
        ui: &mut Ui,
        t: Theme,
        caption: &str,
        text: &mut String,
        hint: &str,
        secret: bool,
    ) -> Response {
        let id = if secret {
            Id::new(KEY_FIELD)
        } else {
            ui.make_persistent_id(caption)
        };
        account_field(ui, t, id, caption, text, hint, secret)
    }

    fn ready(&self) -> bool {
        !self.base.trim().is_empty()
    }

    /// True once Enter asks for the preview from one of the fields.
    fn form(&mut self, ui: &mut Ui, t: Theme) -> bool {
        let opening = begin_entry(ui.ctx(), true);
        let mut submit = false;
        group(ui, t, |ui| {
            let entered = |field: &Response| {
                field.lost_focus() && field.ctx.input(|i| i.key_pressed(Key::Enter))
            };
            let label = Self::field(
                ui,
                t,
                tr("Provider name"),
                &mut self.label,
                tr("My server"),
                false,
            );
            if opening {
                label.request_focus();
                label.scroll_to_me(None);
            }
            ui.add_space(4.);
            let url = Self::field(
                ui,
                t,
                tr("API base URL"),
                &mut self.base,
                "https://example.com/v1",
                false,
            );
            submit |= entered(&label) || entered(&url);
            if url.changed() && !self.key.is_empty() {
                self.key.clear();
                clear_key_field(ui.ctx());
            }
            subtitle(ui,t,tr("Chat Completions · Include the API path. Use HTTPS or a local loopback server."));
            ui.add_space(6.);
            ui.label(
                RichText::new(tr("Model catalog"))
                    .font(design::type_scale::label_large())
                    .color(t.primary),
            );
            let before = self.source;
            preferences::segments(
                ui,
                t,
                &mut self.source,
                [(0, tr("Standard")), (1, "Ollama"), (2, "LM Studio")],
            );
            if before != self.source {
                self.key.clear();
                clear_key_field(ui.ctx());
            }
            subtitle(
                ui,
                t,
                match self.source {
                    1 => tr("Reads local tags and model details. Use the /v1 chat base."),
                    2 => tr("Reads /api/v1/models. Use the /v1 chat base."),
                    _ => tr("Reads /models at this API base. No prompts are sent."),
                },
            );
            ui.add_space(6.);
            if self.same_address() {
                subtitle(
                    ui,
                    t,
                    if self
                        .original
                        .as_ref()
                        .is_some_and(|p| p["anonymous"] == true)
                    {
                        tr("No key required")
                    } else {
                        tr("Uses the active key. Manage keys on the provider page.")
                    },
                );
            } else {
                if self.original.is_some() {
                    subtitle(ui,t,tr("The destination changed. Saved keys stay at the original address until you confirm replacement."));
                }
                let key = Self::field(
                    ui,
                    t,
                    tr("API key (optional)"),
                    &mut self.key,
                    tr("Leave blank for a server without a key"),
                    true,
                );
                submit |= entered(&key);
                subtitle(
                    ui,
                    t,
                    tr("Preview sends this key only to the server above."),
                );
            }
            ui.add_space(6.);
            let manual = Self::field(
                ui,
                t,
                tr("Manual model IDs (optional)"),
                &mut self.manual,
                "model-a, model-b",
                false,
            );
            submit |= entered(&manual);
            if submit && !self.ready() {
                url.request_focus();
            }
            subtitle(
                ui,
                t,
                tr("Separate IDs with commas if the catalog is missing models."),
            );
        });
        submit && self.ready()
    }

    /// The only way forward stays in view below the scrolling fields.
    fn footer(&self, ui: &mut Ui, t: Theme) -> bool {
        if !self.ready() {
            subtitle(ui, t, tr("Enter an API base URL to preview its models."));
        }
        ui.add_enabled_ui(self.ready(), |ui| {
            control(
                ui,
                t,
                ic::CPU,
                tr("Preview models"),
                Kind::Primary,
                vec2(ui.available_width(), 48.),
            )
            .clicked()
        })
        .inner
    }

    fn footer_height(&self, ui: &Ui) -> f32 {
        let gap = ui.spacing().item_spacing.y;
        let hint = if self.ready() {
            0.
        } else {
            gap + ui
                .painter()
                .layout(
                    tr("Enter an API base URL to preview its models.").into(),
                    design::type_scale::body_medium(),
                    Color32::WHITE,
                    ui.available_width(),
                )
                .size()
                .y
        };
        8. + gap + hint + 48.
    }

    fn review(&mut self, ui: &mut Ui, t: Theme) -> Option<Value> {
        let review = self.review.as_ref()?;
        let models = review["preview_models"].as_array()?;
        let replace = review["replace"] == true;
        let mut choice = None;
        let origin = review["origin"].as_str().unwrap_or_default();
        let count = models.len();
        let visible = count.saturating_sub(self.hidden.len());
        let caption = if self.hidden.is_empty() {
            format!(
                "{} · {count} {}",
                self.label,
                if count == 1 {
                    tr("model")
                } else {
                    tr("models")
                }
            )
        } else {
            format!("{} · {visible}/{count} {}", self.label, tr("models"))
        };
        ui.label(
            RichText::new(caption)
                .font(design::type_scale::title_medium())
                .color(t.primary),
        )
        .on_hover_text(origin);
        let short = design::elide(
            ui.painter(),
            origin,
            design::type_scale::body_medium(),
            ui.available_width(),
        );
        ui.label(
            RichText::new(short)
                .font(design::type_scale::body_medium())
                .color(t.muted),
        )
        .on_hover_text(origin);
        if replace {
            subtitle(ui,t,tr("Replacing removes the old keys. Previous conversations will need a new connection."));
        }
        if review["partial"] == true {
            subtitle(
                ui,
                t,
                tr("Incomplete catalog. Some details or models may be missing."),
            );
        }
        ui.horizontal(|ui| {
            let width = ui.available_width() - ui.spacing().item_spacing.x;
            let edit = (width * 0.36).clamp(72., 144.);
            if control(ui, t, "", tr("Edit"), Kind::Tonal, vec2(edit, 48.)).clicked() {
                choice = Some(Value::Null);
            }
            if control(
                ui,
                t,
                "",
                if replace {
                    tr("Replace provider")
                } else {
                    tr("Save provider")
                },
                Kind::Primary,
                vec2((width - edit).max(1.), 48.),
            )
            .clicked()
            {
                choice = self.save_request();
            }
        });
        subtitle(
            ui,
            t,
            tr("Select a model to review and adjust its capabilities."),
        );
        preferences::search(ui, t, &mut self.query, tr("Search models or capabilities"));
        let query = self.query.trim().to_lowercase();
        models::preview(ui, t, models, &query, &mut self.hidden, &mut self.edits);
        if choice.as_ref().is_some_and(Value::is_null) {
            self.leave_preview();
            return None;
        }
        choice
    }
}

pub(super) const SAVE_LOST: &str = "The connection was interrupted. This provider may already be saved. Check the list before saving it again.";

impl Accounts {
    pub(crate) fn previewing(&self) -> bool {
        matches!(&self.entry,Some(Entry::Provider(draft)) if draft.review.is_some())
    }

    pub(crate) fn refreshing(&self) -> bool {
        matches!(&self.request, Some((_,op)) if op == "refresh_models")
    }

    pub(crate) fn is_custom(&self) -> bool {
        definition(&self.info, &self.provider).is_some()
    }

    pub(super) fn new_provider(&mut self, ctx: &Context) {
        self.provider.clear();
        self.message.clear();
        self.entry = Some(Entry::Provider(Box::default()));
        ctx.data_mut(|d| d.insert_temp(Id::new("account-entry-focus"), true));
    }

    pub(crate) fn provider_preview(&mut self, op: &str, value: &Value) {
        let Some(Entry::Provider(draft)) = &mut self.entry else {
            return;
        };
        if op == "compatible_template" {
            if let Some(url) = value["base_url"].as_str() {
                draft.base = url.into();
                draft.label = tr("My server").into();
            }
        } else if value["preview_id"].is_string()
            && value["preview_models"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        {
            let service = (
                draft.base.trim().trim_end_matches('/').to_owned(),
                draft.source,
            );
            if draft.edited_service.as_ref() != Some(&service) {
                draft.edits = Default::default();
                draft.edited_service = Some(service);
            }
            draft.hidden = value["hidden"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            draft.review = Some(value.clone());
        } else {
            self.message =
                tr("Cannot read the model catalog. Check the API base or add a manual model ID.")
                    .into();
        }
    }

    pub(crate) fn save_interrupted(&mut self) {
        if let Some(Entry::Provider(draft)) = &mut self.entry {
            draft.save_lost = true;
        }
    }

    pub(crate) fn provider_saved(&mut self, op: &str, value: &Value) {
        if op == "save_key" && matches!(self.entry, Some(Entry::Key(_))) {
            self.entry = None;
        } else if op == "save_provider"
            && matches!(&self.entry, Some(Entry::Provider(draft)) if draft.review.is_some() || draft.saving)
        {
            if let Some(id) = value["saved_provider"]
                .as_str()
                .filter(|id| definition(&self.info, id).is_some())
            {
                self.provider = id.into();
                self.entry = None;
                self.query.clear();
                self.catalog = false;
            }
        } else if op == "remove_provider" && value["removed_provider"] == self.provider {
            self.provider.clear();
            self.query.clear();
            self.entry = None;
            self.catalog = false;
        }
    }
}

impl Desktop {
    pub(super) fn provider_editor(&mut self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        let Some(Entry::Provider(draft)) = &mut self.accounts.entry else {
            return;
        };
        let reviewing = draft.review.is_some();
        let top = ui.cursor().top();
        // Errors render OUTSIDE the scroll area: after a preview the
        // scroll offset sits at the bottom (where the button was), so
        // an in-scroll message at the top is invisible and the failure
        // looks like "nothing happened".
        if !self.accounts.message.is_empty() {
            failure(ui, t, &self.accounts.message);
        }
        let mut room = (h - (ui.cursor().top() - top)).min(ui.available_height());
        if !reviewing {
            room -= draft.footer_height(ui);
        }
        let (mut action, mut submit) = (None, false);
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        ScrollArea::vertical()
            .id_salt(("provider-editor", reviewing))
            .max_height(room.max(1.))
            .auto_shrink([false, true])
            .animated(t.motion)
            .show(ui, |ui| {
                if reviewing {
                    action = draft.review(ui, t);
                } else {
                    submit = draft.form(ui, t);
                }
            });
        if !reviewing {
            ui.add_space(8.);
            submit |= draft.footer(ui, t);
            if submit {
                clear_key_field(ui.ctx());
                action = Some(draft.preview_request());
            }
        }
        if let Some(p) = action {
            if !self.settings(p) {
                // Never drop a click silently: a request is already in
                // flight (or the bridge is unavailable) — say so.
                self.accounts.message =
                    tr("A connection request is still in progress. Try again in a moment.").into();
            }
        }
    }

    pub(crate) fn catalog_refresh(&mut self, ui: &mut Ui, source: &str, button: bool) {
        let t = self.theme;
        let watch = &self.accounts.watch;
        if watch.partial && !self.accounts.models.is_empty() {
            subtitle(
                ui,
                t,
                tr("Incomplete catalog. Some details or models may be missing."),
            );
        }
        if definition(&self.accounts.info, source).is_none() {
            return;
        }
        let busy = self.accounts.refreshing();
        let mut reload = false;
        ui.horizontal(|ui| {
            if button && icon(ui, t, ic::ARROW_CLOCKWISE, tr("Reload")).clicked() {
                reload = true;
            }
            if self.accounts.models.is_empty() {
                if busy {
                    subtitle(ui, t, tr("Refreshing…"));
                }
                return;
            }
            let status = if busy {
                tr("Refreshing…")
            } else if watch.stale {
                tr("Refresh failed. Showing the previous catalog.")
            } else {
                tr("Updates every minute while open")
            };
            let count = self.accounts.models.len();
            subtitle(
                ui,
                t,
                &format!(
                    "{count} {} · {status}",
                    if count == 1 {
                        tr("model")
                    } else {
                        tr("models")
                    }
                ),
            );
        });
        let clicked = reload;
        if self.accounts.request.is_none() && self.online {
            if let Some(delay) = watch
                .delay(Instant::now())
                .filter(|_| ui.input(|i| i.focused))
            {
                if delay.is_zero() {
                    reload = true;
                } else {
                    ui.ctx().request_repaint_after(delay);
                }
            }
            if reload {
                let mut p = json!({
                    "op":"connect","provider":source,"refresh":true,"prefer_provider":true
                });
                if clicked {
                    p["manual_reload"] = json!(true);
                }
                self.settings(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_catalog_preview_attributes_capabilities_to_the_provider() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let t = Theme::new(Color32::BLUE, false, false);
        let mut draft = ProviderDraft {
            review: Some(json!({"preview_models":[{"id":"fixture","vision":false}]})),
            ..Default::default()
        };
        let out = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                assert!(draft.review(ui, t).is_none());
            });
        });
        let caption = "Select a model to review and adjust its capabilities.";
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(line) if line.galley.text() == tr(caption)
        )));
        assert_ne!(preferences::locale::french(caption), caption);
    }

    #[test]
    fn automatic_catalog_refresh_requests_verified_fallback_without_forcing_a_manual_probe() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let (bridge, mut peer) = crate::bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
        app.online = true;
        app.panel = Some(Panel::Accounts);
        app.accounts.info = json!({"presets":[{"id":"custom-lab","custom":true}]});
        app.accounts.provider = "custom-lab".into();
        app.accounts.catalog = true;
        app.accounts.models = vec![json!({"id":"previous"})];
        app.accounts.query = "prev".into();
        for confirmed in [true, false] {
            app.accounts.watch.last = Some(Instant::now() - REFRESH);
            let _ = ctx.run(Default::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    app.catalog_refresh(ui, "custom-lab", true);
                });
            });
            let (id, method, params) = peer.next().unwrap();
            assert_eq!(method, "settings");
            assert_eq!(
                params,
                json!({"op":"connect","provider":"custom-lab","refresh":true,"prefer_provider":true})
            );
            let result = if confirmed {
                Ok(json!({"models":[{"id":"previous"}],"stale":true}))
            } else {
                Err("Access denied. Check the key and server.".into())
            };
            peer.reply(id, &method, result);
            app.receive(&ctx);
            assert_eq!(app.accounts.query, "prev");
            assert_eq!(app.accounts.models.is_empty(), !confirmed);
            assert_eq!(app.accounts.message.is_empty(), confirmed);
            assert!(!app.accounts.refreshing() && peer.next().is_none());
            assert!(app.accounts.watch.delay(Instant::now()).unwrap() > Duration::from_secs(58));
        }
    }

    #[test]
    fn a_new_connection_keeps_the_provider_form_without_its_key() {
        let key_again = tr("The connection was interrupted. Enter the key again to continue.");
        let preview_again = tr("The connection was interrupted. Preview the models again.");
        let review = json!({"preview_id":"p","preview_models":[{"id":"m"}]});
        for (key, reviewed, pending, notice) in [
            ("synthetic", true, None, key_again),
            ("synthetic", false, Some("preview_provider"), key_again),
            ("synthetic", true, Some("save_provider"), ""),
            ("", true, None, preview_again),
            ("", false, Some("preview_provider"), ""),
            ("", false, None, ""),
        ] {
            let ctx = Context::default();
            crate::design::fonts(&ctx);
            let (bridge, mut peer) = crate::bridge::fixture::pair();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
            app.online = true;
            app.panel = Some(Panel::Accounts);
            app.accounts.info = json!({"presets":[{"id":"custom-lab","custom":true}]});
            app.accounts.entry = Some(Entry::Provider(Box::new(ProviderDraft {
                label: "Lab".into(),
                base: "https://lab.example/v1".into(),
                key: key.into(),
                review: reviewed.then(|| review.clone()),
                ..Default::default()
            })));
            let id = pending.map(|op| {
                assert!(app.settings(json!({"op":op})));
                peer.next().unwrap().0
            });
            peer.push(bridge::Notice::Frame(
                json!({"event":bridge::RECONNECTED,"lost_sends":[]}),
            ));
            app.receive(&ctx);
            let Some(Entry::Provider(draft)) = &app.accounts.entry else {
                panic!("the form must stay open");
            };
            assert_eq!(
                (draft.label.as_str(), draft.base.as_str()),
                ("Lab", "https://lab.example/v1")
            );
            assert!(draft.key.is_empty() && draft.review.is_none());
            assert_eq!(app.accounts.message, notice);
            let Some(id) = id else { continue };
            let saving = pending == Some("save_provider");
            let answer = if saving {
                json!({"saved_provider":"custom-lab","presets":[{"id":"custom-lab","custom":true}]})
            } else {
                review.clone()
            };
            peer.reply(id, "settings", Ok(answer));
            app.receive(&ctx);
            assert_eq!(app.accounts.entry.is_none(), saving);
            // A preview without a key is still good. One with a lost key is not.
            assert_eq!(app.accounts.previewing(), !saving && key.is_empty());
        }
    }

    #[test]
    fn a_lost_answer_is_not_blamed_on_the_key_or_the_address() {
        let maybe = tr(SAVE_LOST);
        let key_again = tr("The connection was interrupted. Enter the key again to continue.");
        for (key, op, notice) in [
            ("synthetic", "save_provider", maybe),
            ("", "save_provider", maybe),
            ("synthetic", "preview_provider", key_again),
            ("", "preview_provider", tr(bridge::INTERRUPTED)),
            ("", "compatible_template", tr(bridge::INTERRUPTED)),
        ] {
            let ctx = Context::default();
            crate::design::fonts(&ctx);
            let (bridge, mut peer) = crate::bridge::fixture::pair();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
            app.online = true;
            app.panel = Some(Panel::Accounts);
            app.accounts.entry = Some(Entry::Provider(Box::new(ProviderDraft {
                label: "Lab".into(),
                key: key.into(),
                ..Default::default()
            })));
            assert!(app.settings(json!({"op":op})));
            // The bridge settles the lost request before it says it is back.
            let id = peer.next().unwrap().0;
            peer.reply(id, "settings", Err(bridge::INTERRUPTED.into()));
            peer.push(bridge::Notice::Frame(
                json!({"event":bridge::RECONNECTED,"lost_sends":[]}),
            ));
            app.receive(&ctx);
            assert_eq!(app.accounts.message, notice);
            if op == "save_provider" {
                let (id, _, params) = peer.next().unwrap();
                assert_eq!(params, json!({"op":"status"}));
                let presets = json!({"presets":[{"id":"custom-lab","custom":true}]});
                peer.reply(id, "settings", Ok(presets));
                app.receive(&ctx);
                assert!(definition(&app.accounts.info, "custom-lab").is_some());
                assert_eq!(app.accounts.message, notice);
            }
            assert!(peer.next().is_none());
            let Some(Entry::Provider(draft)) = &app.accounts.entry else {
                panic!("the form must stay open");
            };
            assert!(draft.label == "Lab" && draft.key.is_empty() && !draft.save_lost);
        }
    }

    #[test]
    fn catalog_refresh_is_lazy_and_errors_never_erase_known_models() {
        let mut watch = CatalogWatch::default();
        assert_eq!(watch.delay(Instant::now()), None);
        let before = [json!({"id":"a"})];
        let after = [json!({"id":"a"}), json!({"id":"b"})];
        watch.loaded(false, false, &[], &before);
        let start = watch.last.unwrap();
        assert_eq!(
            watch.delay(start + Duration::from_secs(59)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            watch.delay(start + Duration::from_secs(60)),
            Some(Duration::ZERO)
        );
        watch.loaded(true, false, &before, &after);
        assert!(watch.added.contains("b"));
        watch.failed();
        assert!(watch.stale);
        assert!(watch.delay(Instant::now()).unwrap() > Duration::from_secs(58));
        watch.loaded(true, false, &after, &before);
        assert!(!watch.stale);
        assert!(watch.added.is_empty());
    }

    #[test]
    fn custom_provider_discards_late_previews_and_redacts_unknown_errors() {
        let mut accounts = Accounts::default();
        accounts.provider_preview(
            "preview_provider",
            &json!({"preview_id":"late","preview_models":[{"id":"x"}]}),
        );
        assert!(accounts.entry.is_none());
        for op in ["preview_provider", "save_provider", "compatible_template"] {
            assert!(
                !preferences::settings_message(op, "synthetic-screen-secret")
                    .contains("synthetic-screen-secret")
            );
        }
    }

    #[test]
    fn preview_choices_follow_the_address_and_list_but_never_another_provider() {
        let mut accounts = Accounts {
            entry: Some(Entry::Provider(Box::new(ProviderDraft {
                base: "https://first.example/v1".into(),
                ..Default::default()
            }))),
            ..Default::default()
        };
        let row = json!({"preview_id":"test","preview_models":[{"id":"m"}]});
        accounts.provider_preview("preview_provider", &row);
        let Some(Entry::Provider(draft)) = &mut accounts.entry else {
            panic!()
        };
        let patch = json!({"vision":true,"audio":false,"tools":null});
        for id in ["m", "unlisted"] {
            draft.edits.add("", id, patch.as_object().unwrap().clone());
        }
        let request = draft.save_request().unwrap();
        assert_eq!(request["overrides"], json!({"m":patch}));
        draft.leave_preview();
        draft.base.push('/');
        accounts.provider_preview("preview_provider", &row);
        let Some(Entry::Provider(draft)) = &mut accounts.entry else {
            panic!()
        };
        assert_eq!(draft.save_request(), Some(request));
        draft.leave_preview();
        draft.base = "https://second.example/v1".into();
        accounts.provider_preview("preview_provider", &row);
        let Some(Entry::Provider(draft)) = &mut accounts.entry else {
            panic!()
        };
        assert!(draft.save_request().unwrap().get("overrides").is_none());
    }

    #[test]
    fn custom_provider_explicit_visibility_can_restore_the_last_hidden_model() {
        let mut accounts = Accounts {
            entry: Some(Entry::Provider(Box::default())),
            ..Default::default()
        };
        accounts.provider_preview(
            "preview_provider",
            &json!({"preview_id":"test","preview_models":[{"id":"a"},{"id":"b"}],"hidden":["a"]}),
        );
        let Some(Entry::Provider(draft)) = &mut accounts.entry else {
            panic!()
        };
        assert_eq!(draft.save_request().unwrap()["hidden"], json!(["a"]));
        draft.hidden.clear();
        assert_eq!(draft.save_request().unwrap()["hidden"], json!([]));
        assert!(draft.leave_preview());
        assert!(draft.save_request().is_none());
    }
}

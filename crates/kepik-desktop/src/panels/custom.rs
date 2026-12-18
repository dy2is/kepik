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
    details: bool,
    manual: String,
    original: Option<Value>,
    review: Option<Value>,
    hidden: BTreeSet<String>,
    query: String,
}

impl ProviderDraft {
    pub(super) fn edit(row: &Value) -> Self {
        Self {
            label: row["label"].as_str().unwrap_or_default().into(),
            base: row["origin"].as_str().unwrap_or_default().into(),
            details: row["details"] == true,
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
        if self.source == 0 && self.details {
            p["details"] = json!(true);
        }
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

    fn form(&mut self, ui: &mut Ui, t: Theme) -> Option<Value> {
        let opening = begin_entry(ui.ctx(), true);
        let mut submit = false;
        group(ui, t, |ui| {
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
            if self.source == 0 {
                design::toggle(
                    ui,
                    t,
                    &mut self.details,
                    tr("Read individual model details"),
                );
            }
            subtitle(
                ui,
                t,
                match self.source {
                    1 => tr("Reads local tags and model details. Use the /v1 chat base."),
                    2 => tr("Reads /api/v1/models. Use the /v1 chat base."),
                    _ if self.details => {
                        tr("Reads up to 24 extra model pages per check. No prompts are sent.")
                    }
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
                Self::field(
                    ui,
                    t,
                    tr("API key (optional)"),
                    &mut self.key,
                    tr("Leave blank for a server without a key"),
                    true,
                );
                subtitle(
                    ui,
                    t,
                    tr("Preview sends this key only to the server above."),
                );
            }
            ui.add_space(6.);
            Self::field(
                ui,
                t,
                tr("Manual model IDs (optional)"),
                &mut self.manual,
                "model-a, model-b",
                false,
            );
            subtitle(
                ui,
                t,
                tr("Separate IDs with commas if the catalog is missing models."),
            );
        });
        let ready = !self.base.trim().is_empty();
        if !ready {
            subtitle(ui, t, tr("Enter an API base URL to preview its models."));
        }
        ui.add_enabled_ui(ready, |ui| {
            submit = control(
                ui,
                t,
                ic::CPU,
                tr("Preview models"),
                Kind::Primary,
                vec2(ui.available_width(), 48.),
            )
            .clicked();
        });
        if submit {
            clear_key_field(ui.ctx());
            return Some(self.preview_request());
        }
        None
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
        subtitle(ui,t,tr("Select a model for details. Capabilities come from the provider. Kepik sends text only here."));
        preferences::search(ui, t, &mut self.query, tr("Search models or capabilities"));
        let query = self.query.trim().to_lowercase();
        models::preview(ui, t, models, &query, &mut self.hidden);
        if choice.as_ref().is_some_and(Value::is_null) {
            self.leave_preview();
            return None;
        }
        choice
    }
}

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

    pub(crate) fn provider_saved(&mut self, op: &str, value: &Value) {
        if op == "save_provider" && self.previewing() {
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
        // Errors render OUTSIDE the scroll area: after a preview the
        // scroll offset sits at the bottom (where the button was), so
        // an in-scroll message at the top is invisible and the failure
        // looks like "nothing happened".
        if !self.accounts.message.is_empty() {
            ui.label(
                RichText::new(&self.accounts.message)
                    .font(design::type_scale::body_medium())
                    .color(t.error),
            );
            ui.add_space(6.);
        }
        let action = ScrollArea::vertical()
            .id_salt(("provider-editor", reviewing))
            .max_height(h.min(ui.available_height()).max(1.))
            .auto_shrink([false, true])
            .animated(t.motion)
            .show(ui, |ui| {
                if reviewing {
                    draft.review(ui, t)
                } else {
                    draft.form(ui, t)
                }
            })
            .inner;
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
        if watch.partial {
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
                let mut p = json!({"op":"connect","provider":source,"refresh":true});
                if clicked
                    && definition(&self.accounts.info, source).is_some_and(|c| c["details"] == true)
                {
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

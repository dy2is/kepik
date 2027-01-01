//! What a person says about a model when the service is silent or wrong. The
//! daemon stores and applies it. This file edits it and shows who said what.
use super::*;
use serde_json::Map;
use std::borrow::Cow;

type Patch = Map<String, Value>;

/// A native provider can reserve reasoning controls for its protocol.
pub(crate) fn apply_connection_policy(value: &mut Value) {
    if value["reasoning_configurable"] != false {
        return;
    }
    for key in ["models", "preview_models"] {
        if let Some(rows) = value.get_mut(key).and_then(Value::as_array_mut) {
            for row in rows.iter_mut().filter(|row| row.is_object()) {
                row["reasoning_configurable"] = json!(false);
            }
        }
    }
}

const FACTS: [(&str, &str); 6] = [
    ("vision", "Images"),
    ("video", "Video"),
    ("audio", "Audio"),
    ("file", "PDF files"),
    ("tools", "Tools"),
    ("reasoning", "Reasoning"),
];
const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
/// Request fields are part of the API. They are never translated.
const FIELDS: [&str; 4] = [
    "reasoning_effort",
    "reasoning",
    "thinking",
    "enable_thinking",
];

/// The daemon shares the default connection's saved overrides with this slot.
const DEFAULT_SERVER: &str = "compatible";

fn override_slot(provider: &str) -> &str {
    if provider.is_empty() {
        DEFAULT_SERVER
    } else {
        provider
    }
}

/// Clicks the daemon has not confirmed. One request runs at a time, so later
/// clicks collect here. `null` returns a key to Auto.
#[derive(Default)]
pub(crate) struct Edits {
    waiting: BTreeMap<(String, String), Patch>,
    sent: Option<((String, String), Patch)>,
}

impl Edits {
    pub fn add(&mut self, provider: &str, model: &str, patch: Patch) {
        self.waiting
            .entry((provider.to_owned(), model.to_owned()))
            .or_default()
            .extend(patch);
    }

    fn next(&mut self) -> Option<Value> {
        let (key, patch) = self.waiting.first_key_value()?;
        let request = json!({"op":"set_model_override","provider":key.0,"model":key.1,
            "override":patch});
        self.sent = Some((key.clone(), patch.clone()));
        Some(request)
    }

    pub(crate) fn confirms(&self, value: &Value) -> bool {
        self.sent.as_ref().is_some_and(|((provider, model), _)| {
            value["provider"] == provider.as_str()
                && value["model"] == model.as_str()
                && (value["row"].is_null() || value["row"]["id"] == model.as_str())
        })
    }

    /// Keep what changed again while the request ran. A refusal drops all
    /// clicks on this model, so its page shows the stored values.
    fn settle(&mut self, accepted: bool) {
        let Some((key, sent)) = self.sent.take() else {
            return;
        };
        let Some(patch) = self.waiting.get_mut(&key) else {
            return;
        };
        patch.retain(|k, v| accepted && sent.get(k) != Some(v));
        if patch.is_empty() {
            self.waiting.remove(&key);
        }
    }

    /// The row as it will be once these clicks are stored.
    pub fn over<'a>(&self, provider: &str, row: &'a Value) -> Cow<'a, Value> {
        if self.waiting.is_empty() {
            return Cow::Borrowed(row);
        }
        let patch = row["id"].as_str().and_then(|id| {
            self.waiting
                .get(&(provider.to_owned(), id.to_owned()))
                .filter(|p| !p.is_empty())
        });
        match patch {
            Some(patch) => {
                let mut row = row.clone();
                let mut wanted = row["overrides"].as_object().cloned().unwrap_or_default();
                for (key, value) in patch {
                    if value.is_null() {
                        wanted.remove(key);
                    } else {
                        wanted.insert(key.clone(), value.clone());
                    }
                }
                apply(&mut row, &wanted);
                Cow::Owned(row)
            }
            None => Cow::Borrowed(row),
        }
    }

    /// The `overrides` of `save_provider`, for the models it saves.
    pub fn for_provider(&self, models: &Value) -> Option<Value> {
        let listed = |id: &str| {
            models
                .as_array()
                .is_some_and(|rows| rows.iter().any(|m| m["id"] == id))
        };
        let chosen: Map<_, _> = self
            .waiting
            .iter()
            .filter(|((_, model), patch)| listed(model) && !patch.is_empty())
            .map(|((_, model), patch)| (model.clone(), patch.clone().into()))
            .collect();
        (!chosen.is_empty()).then(|| chosen.into())
    }
}

fn set_or_remove(row: &mut Value, key: &str, value: Value) {
    if value.is_null() {
        if let Some(row) = row.as_object_mut() {
            row.remove(key);
        }
    } else {
        row[key] = value;
    }
}

/// Put the service's values back, then the person's over them.
fn apply(row: &mut Value, wanted: &Patch) {
    if let Some(old) = row["reported"].as_object().cloned() {
        if old.contains_key("reasoning_levels") && !old.contains_key("reasoning_origin") {
            let origin = if old["reasoning_levels"].is_null() {
                Value::Null
            } else {
                json!("reported")
            };
            set_or_remove(row, "reasoning_origin", origin);
        }
        for (key, value) in old {
            // One field can change several derived capabilities.
            if FACTS.iter().any(|(name, _)| *name == key)
                || matches!(
                    key.as_str(),
                    "reasoning_levels"
                        | "reasoning_field"
                        | "reasoning_origin"
                        | "reasoning_default"
                )
            {
                set_or_remove(row, &key, value);
            }
        }
    }
    let mut reported = Map::new();
    for (key, value) in wanted {
        reported.insert(key.clone(), row[key].clone());
        row[key] = value.clone();
        if key == "reasoning_levels" {
            reported.insert("reasoning_origin".into(), row["reasoning_origin"].clone());
            row["reasoning_origin"] = json!("manual");
        }
    }
    let shown = !wanted.is_empty();
    set_or_remove(
        row,
        "overrides",
        if shown { json!(wanted) } else { Value::Null },
    );
    set_or_remove(
        row,
        "reported",
        if shown { json!(reported) } else { Value::Null },
    );
}

fn chosen(row: &Value, key: &str) -> bool {
    row["overrides"].get(key).is_some_and(|v| !v.is_null())
}

pub(super) fn service<'a>(row: &'a Value, key: &str) -> &'a Value {
    if chosen(row, key) || row["reported"].get(key).is_some() {
        &row["reported"][key]
    } else {
        &row[key]
    }
}

fn from_service(value: &str) -> String {
    format!("{} ({} {value})", tr("Auto"), tr("service:"))
}

fn source(ui: &mut Ui, t: Theme, caption: &str, row: &Value, key: &str) {
    let (text, ink) = if chosen(row, key) {
        (tr("Set by you"), t.primary)
    } else if key == "reasoning_levels" && service(row, "reasoning_origin") == "standard" {
        (tr("Standard levels"), t.muted)
    } else if service(row, key).is_null() {
        (tr("Not reported"), t.muted)
    } else {
        (tr("Reported by the service"), t.muted)
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.;
        ui.label(RichText::new(caption).font(type_scale::title_small()));
        ui.label(
            RichText::new(text)
                .font(type_scale::body_small())
                .color(ink),
        );
    });
}

/// One option of a set that wraps. The width leaves room for the check mark,
/// so choosing never moves the neighbors.
fn chip(ui: &mut Ui, t: Theme, group: &str, text: &str, on: bool, kind: WidgetType) -> bool {
    let font = type_scale::label_large();
    // Measure against a fresh line. The wrapped layout decides when to
    // break, otherwise the final chip on each line can be blank.
    let room = (ui.max_rect().width() - 44.).max(1.);
    let shown = design::elide(ui.painter(), text, font.clone(), room);
    // The same selected role as the Yes / No groups above.
    let ink = if on { t.on_primary } else { t.text };
    let galley = ui.painter().layout_no_wrap(shown, font, ink);
    let size = vec2((galley.size().x + 44.).max(48.), 48.);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(kind, response.enabled(), on, format!("{group}, {text}"))
    });
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    let state = design::Interaction::sample(&response, t);
    let body = rect.shrink2(vec2(0., 4.));
    let radius = CornerRadius::same(if on {
        shape::MEDIUM
    } else {
        shape::full(body.height())
    });
    let p = ui.painter();
    p.rect_filled(body, radius, if on { t.primary } else { t.high });
    state.paint(p, body, radius, ink, if on { ink } else { t.primary });
    let mut x = rect.center().x - galley.size().x * 0.5;
    if on {
        p.text(
            pos2(rect.left() + 18., rect.center().y),
            Align2::CENTER_CENTER,
            ic::CHECK,
            design::symbol(16.),
            ink,
        );
        x = rect.left() + 32.;
    }
    p.galley(
        pos2(x, rect.center().y - galley.size().y * 0.5),
        galley,
        ink,
    );
    response
        .on_hover_text(text)
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}

fn compatible(field: Option<&str>, level: &str) -> bool {
    match field {
        Some("thinking" | "enable_thinking") => matches!(level, "none" | "on"),
        Some("reasoning_effort") => level != "on",
        _ => true,
    }
}

fn field_change(row: &Value, value: Value) -> Patch {
    let mut patch = Map::new();
    if row["overrides"]["reasoning_levels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|level| !compatible(value.as_str(), level))
    {
        patch.insert("reasoning_levels".into(), Value::Null);
    }
    patch.insert("reasoning_field".into(), value);
    patch
}

fn levels(ui: &mut Ui, t: Theme, row: &Value) -> Option<Value> {
    const KEY: &str = "reasoning_levels";
    let caption = tr("Reasoning levels");
    if row["reasoning"] == false {
        panels::subtitle(ui, t, tr("Set Reasoning to Yes to choose its levels."));
        return None;
    }
    source(ui, t, caption, row, KEY);
    let names = |v: &Value| -> Vec<String> {
        let ids = v.as_array().into_iter().flatten();
        ids.filter_map(|v| v.as_str().map(str::to_owned)).collect()
    };
    let listed = names(service(row, KEY));
    let current = if chosen(row, KEY) {
        names(&row[KEY])
    } else {
        vec![]
    };
    let field = row["overrides"]["reasoning_field"].as_str();
    let mut options: Vec<String> = LEVELS.map(str::to_owned).to_vec();
    if matches!(
        row["reasoning_field"].as_str(),
        Some("thinking" | "enable_thinking" | "reasoning")
    ) {
        options.push("on".into());
    }
    for id in listed.iter().chain(&current) {
        if !options.contains(id) {
            options.push(id.clone());
        }
    }
    if row["reasoning_protocol"] == "gemini" {
        options.retain(|level| {
            matches!(
                level.as_str(),
                "minimal" | "low" | "medium" | "high" | "xhigh"
            )
        });
    } else {
        options.retain(|level| compatible(field, level));
    }
    let auto = if listed.is_empty() || service(row, "reasoning_origin") == "standard" {
        tr("Auto").to_owned()
    } else {
        let labels: Vec<_> = listed.iter().map(|id| effort::label(id)).collect();
        from_service(&labels.join(", "))
    };
    let mut next = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6., 0.);
        if chip(
            ui,
            t,
            caption,
            &auto,
            current.is_empty(),
            WidgetType::Checkbox,
        ) && !current.is_empty()
        {
            next = Some(Value::Null);
        }
        for id in &options {
            let on = current.contains(id);
            if chip(ui, t, caption, effort::label(id), on, WidgetType::Checkbox) {
                let kept: Vec<_> = options
                    .iter()
                    .filter(|o| if *o == id { !on } else { current.contains(o) })
                    .collect();
                next = Some(if kept.is_empty() {
                    Value::Null
                } else {
                    json!(kept)
                });
            }
        }
    });
    next
}

fn advanced(ui: &mut Ui, t: Theme, row: &Value) -> Option<Value> {
    const KEY: &str = "reasoning_field";
    let label = tr("Advanced");
    let id = ui.make_persistent_id("advanced");
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 48.), Sense::click());
    let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    if response.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), label));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(open));
    let state = design::Interaction::sample(&response, t);
    let radius = CornerRadius::same(shape::MEDIUM);
    state.paint(ui.painter(), rect, radius, t.text, t.primary);
    let turn =
        design::motion::Spring::FastSpatial.sample(ui.ctx(), id.with("turn"), open, t.motion);
    design::motion::chevron(
        ui.painter(),
        rect.left_center() + vec2(14., 0.),
        turn,
        t.muted,
    );
    ui.painter().text(
        rect.left_center() + vec2(30., 0.),
        Align2::LEFT_CENTER,
        label,
        type_scale::label_large(),
        t.text,
    );
    response.on_hover_cursor(CursorIcon::PointingHand);
    let mut next = None;
    design::motion::collapsible(ui, id.with("body"), open, t.motion, |ui| {
        let caption = tr("Request field for the reasoning level");
        source(ui, t, caption, row, KEY);
        let current = chosen(row, KEY).then(|| row[KEY].as_str()).flatten();
        let auto = service(row, KEY).as_str().unwrap_or(FIELDS[0]);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6., 0.);
            let auto = format!("{} ({auto})", tr("Auto"));
            if chip(
                ui,
                t,
                caption,
                &auto,
                current.is_none(),
                WidgetType::RadioButton,
            ) && current.is_some()
            {
                next = Some(Value::Null);
            }
            for field in FIELDS {
                let on = current == Some(field);
                if chip(ui, t, caption, field, on, WidgetType::RadioButton) && !on {
                    next = Some(json!(field));
                }
            }
        });
        panels::subtitle(
            ui,
            t,
            tr("Change this only if the service documents another field."),
        );
        if chosen(row, "reasoning_levels") {
            panels::subtitle(
                ui,
                t,
                tr("If this field cannot send your levels, changing it resets the levels to Auto."),
            );
        }
    });
    next
}

/// Returns the keys that changed.
pub(super) fn editor(ui: &mut Ui, t: Theme, row: &Value) -> Option<Patch> {
    let mut patch = Patch::new();
    ui.label(
        RichText::new(tr("What this model accepts"))
            .font(type_scale::emphasized(type_scale::title_medium())),
    );
    panels::subtitle(
        ui,
        t,
        tr("Yes lets Kepik try a feature. The service must still support it."),
    );
    let fixed = row["reasoning_configurable"] == false;
    // Keep Yes / No in the same columns across all six groups.
    let auto_width = ["yes", "no"]
        .into_iter()
        .map(|name| {
            ui.painter()
                .layout_no_wrap(
                    from_service(tr(name)),
                    type_scale::emphasized(type_scale::label_large()),
                    t.text,
                )
                .size()
                .x
        })
        .fold(0., f32::max);
    for (key, name) in FACTS {
        if fixed && key == "reasoning" {
            continue;
        }
        ui.push_id(key, |ui| {
            ui.add_space(4.);
            source(ui, t, tr(name), row, key);
            let auto = match service(row, key).as_bool() {
                Some(true) => from_service(tr("yes")),
                Some(false) => from_service(tr("no")),
                None => tr("Auto").to_owned(),
            };
            let before = chosen(row, key).then(|| row[key].as_bool()).flatten();
            let mut value = before;
            preferences::named_segments(
                ui,
                t,
                tr(name),
                auto_width,
                &mut value,
                [
                    (None, auto.as_str()),
                    (Some(true), tr("Yes")),
                    (Some(false), tr("No")),
                ],
            );
            if value != before {
                patch.insert(key.into(), json!(value));
            }
        });
    }
    ui.add_space(4.);
    if fixed {
        let levels: Vec<_> = row["reasoning_levels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(effort::label)
            .collect();
        let label = if levels.is_empty() {
            match row["reasoning"].as_bool() {
                Some(true) => tr("Yes"),
                Some(false) => tr("No"),
                None => tr("Unknown"),
            }
            .to_owned()
        } else {
            levels.join(", ")
        };
        ui.label(
            RichText::new(format!("{} · {label}", tr("Reasoning"))).font(type_scale::title_small()),
        );
        panels::subtitle(
            ui,
            t,
            tr("The connection determines which reasoning levels are available."),
        );
    } else {
        if let Some(value) = levels(ui, t, row) {
            patch.insert("reasoning_levels".into(), value);
        }
        if row["reasoning"] != false && row["reasoning_protocol"] != "gemini" {
            if let Some(value) = advanced(ui, t, row) {
                patch.extend(field_change(row, value));
            }
        }
    }
    if let Some(set) = row["overrides"].as_object().filter(|set| !set.is_empty()) {
        let size = vec2(ui.available_width(), 48.);
        if design::control(ui, t, ic::UNDO, tr("Reset to Auto"), Kind::Plain, size).clicked() {
            patch = set.keys().map(|key| (key.clone(), Value::Null)).collect();
        }
    }
    (!patch.is_empty()).then_some(patch)
}

impl Desktop {
    /// The page of one model, for any provider. It works without its catalog,
    /// but only the catalog says what the service reports.
    pub(crate) fn open_model_facts(&mut self, source: &str, model: &str) {
        let loaded = self.panel == Some(Panel::Models)
            && self.picker.source.as_deref() == Some(source)
            && !self.accounts.models.is_empty();
        // The default native route and the compatible server share storage
        // but accept different request fields. Never infer one from a model ID.
        let native_default = source.is_empty()
            && if loaded {
                self.accounts
                    .models
                    .iter()
                    .any(|row| row["id"] == model && row["reasoning_protocol"] == "gemini")
            } else {
                self.effort.default_gemini(&self.session, model)
            };
        let provider = if native_default {
            source
        } else {
            override_slot(source)
        };
        self.cancel_picker_requests();
        self.picker = Picker::default();
        self.accounts.provider = provider.into();
        self.accounts.query.clear();
        self.accounts.message.clear();
        self.accounts.entry = Some(Entry::Facts(model.into()));
        self.from_picker = false;
        self.panel = Some(Panel::Accounts);
        self.accounts.catalog = loaded;
        if !loaded {
            self.accounts.models.clear();
            if native_default {
                self.settings(json!({"op":"status"}));
            } else {
                self.settings(json!({"op":"connect","provider":provider}));
            }
        }
    }

    pub(crate) fn model_facts(&mut self, ui: &mut Ui) {
        let Some(Entry::Facts(model)) = &self.accounts.entry else {
            return;
        };
        let provider = &self.accounts.provider;
        let row = match self.accounts.models.iter().find(|m| m["id"] == *model) {
            Some(row) => Cow::Borrowed(row),
            None => {
                let mut row = json!({"id":model});
                if let Some(saved) =
                    self.accounts.info["overrides"][override_slot(provider)][model].as_object()
                {
                    apply(&mut row, saved);
                }
                Cow::Owned(row)
            }
        };
        let mut row = self.accounts.edits.over(provider, &row);
        if (provider == "google"
            || provider.is_empty() && self.effort.default_gemini(&self.session, model))
            && row["reasoning_protocol"].is_null()
        {
            row.to_mut()["reasoning_protocol"] = json!("gemini");
        }
        if self.editing_active_model(provider, model) && self.active_model_has_fixed_levels() {
            row.to_mut()["reasoning_configurable"] = json!(false);
        }
        if let Some(patch) = catalog::facts(ui, self.theme, &row) {
            let (provider, model) = (provider.clone(), model.clone());
            self.edit_model(&provider, &model, patch);
        }
    }

    pub(crate) fn edit_model(&mut self, provider: &str, model: &str, patch: Patch) {
        self.accounts.edits.add(provider, model, patch);
        self.send_model_edits();
    }

    fn editing_active_model(&self, provider: &str, model: &str) -> bool {
        !self.session.is_empty()
            && self.model == model
            && (self.matches_provider(provider)
                || provider == DEFAULT_SERVER && self.matches_provider(""))
    }

    /// Called again when a settings request ends.
    pub(crate) fn send_model_edits(&mut self) {
        if self.accounts.request.is_some() {
            return;
        }
        if let Some(mut request) = self.accounts.edits.next() {
            if self.editing_active_model(
                request["provider"].as_str().unwrap_or_default(),
                request["model"].as_str().unwrap_or_default(),
            ) {
                request["session_id"] = json!(self.session);
            }
            if !self.settings(request) {
                self.accounts.edits.settle(false);
                self.accounts.message = tr("Could not save this choice. Try again.").into();
            }
        }
    }

    pub(crate) fn model_edit_failed(&mut self) {
        self.accounts.edits.settle(false);
    }

    pub(crate) fn model_edit_saved(&mut self, value: &Value) {
        self.accounts.edits.settle(true);
        let (Some(provider), Some(model)) = (value["provider"].as_str(), value["model"].as_str())
        else {
            return;
        };
        // A person may have left this model page while the request ran.
        if self.editing_active_model(provider, model) {
            let reasoning = &value["reasoning"];
            let inputs = &value["composer"]["inputs"];
            if reasoning["session_id"] == self.session
                && reasoning["model"] == self.model
                && inputs.is_object()
            {
                self.inputs = inputs.clone();
                self.effort = effort::Effort::from_snapshot(reasoning);
            } else {
                // In Admin the settings worker has no session. Ask the chat.
                self.refresh_model_facts(value);
                self.load_effort();
            }
        }
        let source = if self.panel == Some(Panel::Models) {
            self.picker.source.as_deref().unwrap_or_default()
        } else {
            &self.accounts.provider
        };
        if provider != source && !(provider == DEFAULT_SERVER && source.is_empty()) {
            return;
        }
        if let Some(row) = self.accounts.models.iter_mut().find(|m| m["id"] == model) {
            if value["row"]["id"] == model {
                *row = value["row"].clone();
            } else {
                let saved = self.accounts.info["overrides"][override_slot(provider)][model]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                apply(row, &saved);
            }
        }
    }

    /// The notices beside the attachments follow a change to the model in use.
    fn refresh_model_facts(&mut self, value: &Value) {
        let row = &value["row"];
        if !row.is_object() {
            return;
        }
        for (key, _) in &FACTS[..4] {
            if let Some(input) = self.inputs[key].as_object_mut() {
                let source = match (chosen(row, key), row[key].is_null()) {
                    (true, _) => json!("person"),
                    (false, true) => Value::Null,
                    (false, false) => json!("service"),
                };
                input.insert("value".into(), row[key].clone());
                input.insert("source".into(), source);
            }
        }
    }
}

#[cfg(test)]
mod tests;

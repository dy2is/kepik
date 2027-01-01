//! Manual model facts stay separate from the service's reported values.
//! A patch contains only the touched keys. Null means "back to Auto".
use super::super::effort::choice_label;
use super::*;

pub(super) type Patch = BTreeMap<&'static str, Value>;
const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const FIELDS: [&str; 4] = [
    "reasoning_effort",
    "reasoning",
    "thinking",
    "enable_thinking",
];

pub(super) fn editable(key: &str) -> bool {
    matches!(
        key,
        "vision" | "audio" | "video" | "file" | "tools" | "reasoning"
    )
}

fn reported<'a>(model: &'a Value, key: &str) -> &'a Value {
    model["reported"].get(key).unwrap_or(&model[key])
}

fn flag_row(name: &str, key: &'static str, current: &Value, service: &Value) -> Row {
    let source = match service.as_bool() {
        Some(true) => "Reported by the service: Yes",
        Some(false) => "Reported by the service: No",
        None => "Not reported",
    };
    let (label, next, hint) = match current.as_bool() {
        Some(true) => (
            "Yes",
            json!(false),
            format!("Set by you. {source}. Enter for No."),
        ),
        Some(false) => (
            "No",
            Value::Null,
            format!("Set by you. {source}. Enter for Auto."),
        ),
        None => ("Auto", json!(true), format!("{source}. Enter for Yes.")),
    };
    action(name, &hint, label, Choice::SetFact(key, next))
}

fn compatible(field: Option<&str>, level: &str) -> bool {
    match field {
        Some("thinking" | "enable_thinking") => matches!(level, "none" | "on"),
        Some("reasoning_effort") => level != "on",
        _ => true,
    }
}

fn names(values: &Value) -> Vec<&str> {
    let list = values.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).collect()
}

fn levels_label(values: &Value) -> String {
    let labels: Vec<_> = names(values).into_iter().map(choice_label).collect();
    if labels.is_empty() {
        "Not reported".to_owned()
    } else {
        labels.join(", ")
    }
}

fn toggle_level(options: &[&str], current: &[&str], level: &str) -> Value {
    let mut kept = options.to_vec();
    kept.retain(|name| current.contains(name) != (*name == level));
    if kept.is_empty() {
        Value::Null
    } else {
        json!(kept)
    }
}

impl Settings {
    pub(in crate::settings) fn has_editor(&self) -> bool {
        self.accounts.custom.saved.is_some()
    }

    pub(in crate::settings::accounts) fn open_details(&mut self, id: &str) {
        self.discard_edits();
        self.enter_page(Page::Details(id.to_owned()));
    }

    pub(in crate::settings) fn discard_edits(&mut self) {
        self.accounts.custom.edits.clear();
    }

    pub(super) fn detail_header(&self, id: &str) -> Vec<Row> {
        let dir = &self.accounts.custom;
        let row = if !self.has_editor() {
            Row::new(id, "Reported by the service.", "")
        } else if dir.draft.is_some() {
            Row::new(
                id,
                "Your changes take effect when you save the provider.",
                "",
            )
        } else {
            Row::new(id, "Each change is saved at once.", "")
        };
        vec![row]
    }

    pub(super) fn detail_model(&self, id: &str) -> &Value {
        self.accounts
            .custom
            .metadata
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or(&Value::Null)
    }

    fn setting<'a>(&'a self, id: &str, key: &str) -> &'a Value {
        let dir = &self.accounts.custom;
        let changes = match &dir.draft {
            Some(draft) => draft.overrides.get(id),
            None => Some(&dir.edits),
        };
        if let Some(value) = changes.and_then(|patch| patch.get(key)) {
            return value;
        }
        let model = self.detail_model(id);
        if let Some(old) = &dir.draft {
            if !old.reuse() || old.preview.as_ref().is_some_and(|p| p["replace"] == true) {
                return &model["overrides"][key];
            }
        }
        let saved = dir
            .saved
            .as_ref()
            .and_then(|table| table.get(&self.provider));
        saved
            .and_then(|models| models.get(id))
            .and_then(|row| row.get(key))
            .unwrap_or(&model["overrides"][key])
    }

    pub(super) fn add_override_rows(&self, rows: &mut Vec<Row>, id: &str, model: &Value) {
        let configurable = model["reasoning_configurable"]
            .as_bool()
            .or(self.accounts.custom.levels_configurable)
            .unwrap_or(true);
        for (key, title) in FLAGS {
            if key == "reasoning" && !configurable {
                rows.push(Row::new(
                    title,
                    "Managed by the connection. Use /effort for this session.",
                    "Automatic",
                ));
                continue;
            }
            if editable(key) {
                rows.push(flag_row(
                    title,
                    key,
                    self.setting(id, key),
                    reported(model, key),
                ));
            }
        }
        if !configurable {
            return;
        }
        let current = self.setting(id, "reasoning_levels");
        let levels = levels_label(reported(model, "reasoning_levels"));
        let hint = if current.is_array() {
            format!("Set by you. Enter to restore Auto. Service: {levels}.")
        } else {
            format!("Service: {levels}. Select individual levels below.")
        };
        rows.push(action(
            "Reasoning levels",
            &hint,
            if current.is_array() { "Manual" } else { "Auto" },
            Choice::SetFact("reasoning_levels", Value::Null),
        ));
        let field = self.setting(id, "reasoning_field").as_str();
        let disabled = self.setting(id, "reasoning") == false;
        let current = names(current);
        let mut options = LEVELS.to_vec();
        // Only these fields can carry a plain "on".
        if matches!(
            field.or(reported(model, "reasoning_field").as_str()),
            Some("thinking" | "enable_thinking" | "reasoning")
        ) {
            options.push("on");
        }
        for name in names(reported(model, "reasoning_levels"))
            .into_iter()
            .chain(current.iter().copied())
        {
            if !options.contains(&name) {
                options.push(name);
            }
        }
        let gemini = self.provider == "google" || model["reasoning_protocol"] == "gemini";
        if gemini {
            options.retain(|name| matches!(*name, "minimal" | "low" | "medium" | "high" | "xhigh"));
        } else {
            options.retain(|name| compatible(field, name));
        }
        for name in options.iter().copied() {
            let yes = current.contains(&name);
            let label = format!("  {}", choice_label(name));
            if disabled {
                rows.push(Row::new(
                    &label,
                    "Set Reasoning to Auto or Yes to use levels.",
                    if yes { "Inactive" } else { "Unavailable" },
                ));
                continue;
            }
            let hint = match name {
                "none" => "Explicitly ask for no reasoning.",
                "on" => "Enable reasoning for an on/off service.",
                _ => "Select each level this service can accept.",
            };
            rows.push(
                Row::switch(&label, hint, yes).to(Target::Custom(Choice::SetFact(
                    "reasoning_levels",
                    toggle_level(&options, &current, name),
                ))),
            );
        }
        if gemini {
            return;
        }
        let first = field
            .and_then(|key| FIELDS.iter().position(|name| *name == key))
            .map_or(0, |i| i + 1);
        let next = FIELDS.get(first).filter(|_| !disabled);
        let hint = if disabled {
            "Reasoning is disabled. Enter restores the default field.".to_owned()
        } else if let Some(next) = next.filter(|next| !self.sends_levels(id, Some(**next))) {
            format!("Next: {next}. It cannot send your levels, so they return to Auto.")
        } else if let Some(key) = reported(model, "reasoning_field").as_str() {
            format!("Reported by the service: {key}. Enter to cycle.")
        } else {
            "Request field for compatible providers. Enter to cycle.".to_owned()
        };
        rows.push(action(
            "Advanced · Request field",
            &hint,
            field.unwrap_or("Auto"),
            Choice::SetFact("reasoning_field", json!(next)),
        ));
    }

    fn sends_levels(&self, id: &str, field: Option<&str>) -> bool {
        let levels = names(self.setting(id, "reasoning_levels"));
        levels.into_iter().all(|level| compatible(field, level))
    }

    // The default connection shares the "compatible" storage slot, but its
    // native protocol is resolved only with an empty provider on the wire.
    fn override_provider(&self, id: &str) -> &str {
        if self.provider == "compatible" && self.detail_model(id)["reasoning_protocol"] == "gemini"
        {
            ""
        } else {
            &self.provider
        }
    }

    /// Outside a new provider, each choice is saved at once.
    pub(super) fn set_fact(&mut self, key: &'static str, value: &Value) -> Action {
        let Page::Details(id) = &self.accounts.page else {
            return Action::None;
        };
        let id = id.clone();
        let mut patch = Patch::from([(key, value.clone())]);
        if key == "reasoning_field" && !self.sends_levels(&id, value.as_str()) {
            patch.insert("reasoning_levels", Value::Null);
        }
        let label = |s: &Self| s.rows().get(s.index).map(|row| row.label.clone());
        let row = label(self);
        let dir = &mut self.accounts.custom;
        let action = if let Some(draft) = &mut dir.draft {
            draft.overrides.entry(id).or_default().extend(patch);
            self.message = "In preview. Esc returns to the list. Save provider to apply.".into();
            Action::None
        } else {
            dir.edits = patch;
            Action::Request(
                json!({"op":"set_model_override", "provider":self.override_provider(&id),
                "model":id, "override":self.accounts.custom.edits}),
            )
        };
        // Another request field can add or remove a level above this row.
        if let Some(index) = self
            .rows()
            .iter()
            .position(|r| Some(&r.label) == row.as_ref())
        {
            self.index = index;
        }
        action
    }

    pub(in crate::settings) fn override_reply(&mut self, result: &Value) -> bool {
        let Page::Details(id) = &self.accounts.page else {
            return false;
        };
        if self.accounts.custom.edits.is_empty() {
            return false;
        }
        if result["model"] != *id
            || result["provider"] != self.override_provider(id)
            || !result["overrides"].is_object()
            || !(result["row"]["id"] == *id || result.get("row").is_some_and(Value::is_null))
        {
            self.refused("No matching confirmation. Reopen details to check your settings.".into());
            return true;
        }
        let dir = &mut self.accounts.custom;
        dir.saved = Some(result["overrides"].clone());
        let index = dir.metadata.iter().position(|m| m["id"] == *id);
        if result["row"].is_object() {
            if let Some(index) = index {
                dir.metadata[index] = result["row"].clone();
            } else {
                dir.metadata.push(result["row"].clone());
            }
        } else if let Some(index) = index {
            let model = &mut dir.metadata[index];
            if let Some(reports) = model["reported"].as_object().cloned() {
                for (key, value) in reports {
                    model[key] = value;
                }
            }
            model["overrides"] = result["overrides"][&self.provider][id].clone();
            model["reported"] = Value::Null;
        }
        dir.edits.clear();
        self.message = "Model settings saved.".into();
        true
    }
}

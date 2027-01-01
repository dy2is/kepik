//! Terminal editor for the paired daemon's custom providers. Never persist a
//! draft in preferences, include the key in Debug or accept a model from a
//! preview as a session choice.
use super::*;

mod overrides;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const FORMAT: [&str; 3] = ["standard", "ollama", "lmstudio"];
const FORMAT_NAME: [&str; 3] = ["Standard", "Ollama", "LM Studio"];
const FLAGS: [(&str, &str); 8] = [
    ("vision", "Images"),
    ("video", "Video"),
    ("audio", "Audio"),
    ("file", "PDF files"),
    ("tools", "Tools"),
    ("reasoning", "Reasoning"),
    ("streaming", "Streaming"),
    ("structured_output", "Structured output"),
];

#[derive(Clone, Copy)]
pub(in crate::settings) enum Field {
    Label,
    Address,
    Key,
    Manual,
}

impl Field {
    pub(in crate::settings) fn visible(self) -> bool {
        !matches!(self, Self::Key)
    }
    pub(in crate::settings) fn label(self) -> &'static str {
        match self {
            Self::Label => "Provider name",
            Self::Address => "API base URL",
            Self::Key => "API key (optional)",
            Self::Manual => "Manual model IDs",
        }
    }

    pub(in crate::settings) fn hint(self) -> &'static str {
        match self {
            Self::Label => "Use a unique name, up to 60 characters.",
            Self::Address => "Include the API path. Use HTTPS or HTTP on loopback.",
            Self::Key => "Enter a key only for this address, or leave empty.",
            Self::Manual => "Optional. Separate missing model IDs with commas.",
        }
    }
}

pub(in crate::settings) enum Choice {
    New,
    Edit,
    Import,
    Format,
    Field(Field),
    Preview,
    Save,
    Remove,
    Confirm,
    Details(String),
    Visibility(String),
    SetFact(&'static str, Value),
}

#[derive(Clone, Default)]
struct Draft {
    label: String,
    base: String,
    key: String,
    manual: String,
    source: usize,
    old: Option<Value>,
    preview: Option<Value>,
    hidden: BTreeSet<String>,
    overrides: BTreeMap<String, overrides::Patch>,
}

impl std::fmt::Debug for Draft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private provider draft]")
    }
}

impl Draft {
    fn edit(old: &Value) -> Self {
        Self {
            label: old["label"].as_str().unwrap_or_default().into(),
            base: old["origin"].as_str().unwrap_or_default().into(),
            manual: old["manual"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            source: FORMAT
                .iter()
                .position(|f| old["source"] == *f)
                .unwrap_or_default(),
            old: Some(old.clone()),
            ..Default::default()
        }
    }
    fn reuse(&self) -> bool {
        self.old.as_ref().is_some_and(|p| {
            p["origin"] == self.base.trim().trim_end_matches('/')
                && p["source"] == FORMAT[self.source]
        })
    }
    fn request(&self, save: bool) -> Option<Value> {
        let mut p = if save {
            let proof = self.preview.as_ref()?;
            json!({"op":"save_provider","preview_id":proof["preview_id"].as_str()?,"replace":proof["replace"]==true})
        } else {
            let ids: Vec<_> = self
                .manual
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect();
            let mut p = json!({"op":"preview_provider","label":self.label.trim(),"base_url":self.base.trim(),
                "source":FORMAT[self.source],"manual":ids});
            if let Some(old) = &self.old {
                p["provider"] = old["id"].clone();
                p["revision"] = old["revision"].clone();
            }
            p
        };
        if save
            && (!self.hidden.is_empty()
                || self
                    .preview
                    .as_ref()
                    .is_some_and(|p| p["had_hidden"] == true))
        {
            p["hidden"] = json!(self.hidden);
        }
        if save && !self.overrides.is_empty() {
            p["overrides"] = json!(self.overrides);
        }
        if !self.reuse() && !self.key.is_empty() {
            p["key"] = json!(self.key);
        }
        Some(p)
    }
}

#[derive(Default, Clone, Debug)]
pub(super) struct Directory {
    pub supported: bool,
    pub import: bool,
    draft: Option<Draft>,
    metadata: Vec<Value>,
    last: Option<Instant>,
    edits: overrides::Patch,
    saved: Option<Value>,
    levels_configurable: Option<bool>,
}

impl Directory {
    pub fn reset(&mut self) {
        self.edits.clear();
        self.levels_configurable = None;
        self.draft = None;
        self.metadata.clear();
        self.last = None;
    }
}

impl Accounts {
    pub(in crate::settings) fn catalog_page(&self) -> bool {
        matches!(self.page, Page::Models | Page::Review)
    }
}

fn action(label: &str, hint: &str, value: &str, choice: Choice) -> Row {
    Row::new(label, hint, value).to(Target::Custom(choice))
}

impl Settings {
    /// A provider that is not saved yet.
    pub(in crate::settings) fn has_draft(&self) -> bool {
        self.accounts.custom.draft.is_some()
    }

    pub(super) fn custom_provider(&self) -> Option<&Value> {
        self.providers
            .iter()
            .find(|p| p["custom"] == true && p["id"] == self.provider)
    }

    pub(super) fn custom_status(&mut self, result: &Value) {
        if result["overrides"].is_object() {
            self.accounts.custom.saved = Some(result["overrides"].clone());
        }
        if result["custom_providers"].is_boolean() {
            self.accounts.custom.supported = result["custom_providers"] == true;
        }
        if result["can_import"].is_boolean() {
            self.accounts.custom.import = result["can_import"] == true;
        }
        let saved = result["saved_provider"].as_str();
        let removed = result["removed_provider"].as_str();
        if saved.is_none() && removed.is_none() {
            return;
        }
        self.accounts.reset_page();
        self.index = 0;
        self.query.clear();
        self.models.clear();
        self.provider = saved.unwrap_or_default().into();
        if self.custom_provider().is_some() {
            let message = std::mem::take(&mut self.message);
            self.enter_page(Page::Provider);
            self.message = message;
        }
    }

    pub(in crate::settings) fn custom_reply(&mut self, result: &Value) -> bool {
        if let Some(base) = result["base_url"].as_str() {
            if let Some(draft) = &mut self.accounts.custom.draft {
                draft.base = base.into();
                self.message.clear();
            }
            return true;
        }
        if result["preview_models"].is_array() || result["models"].is_array() {
            self.accounts.custom.levels_configurable = result["reasoning_configurable"].as_bool();
        }
        if let Some(models) = result["preview_models"].as_array() {
            if !matches!(self.accounts.page, Page::Setup) || !result["preview_id"].is_string() {
                return true;
            }
            if let Some(draft) = &mut self.accounts.custom.draft {
                // A refreshed preview may no longer contain an edited model.
                draft
                    .overrides
                    .retain(|id, _| models.iter().any(|row| row["id"] == *id));
                draft.hidden = result["hidden"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                draft.preview = Some(
                    json!({"preview_id":result["preview_id"],"replace":result["replace"],"origin":result["origin"],"had_hidden":!draft.hidden.is_empty()}),
                );
                self.accounts.custom.metadata = models.clone();
                self.enter_page(Page::Review);
                self.message = if result["partial"] == true {
                    "Incomplete catalog. Some details or models may be missing.".into()
                } else {
                    format!(
                        "{} models · {}",
                        models.len(),
                        result["origin"].as_str().unwrap_or_default()
                    )
                };
                // Start on a model. Saving always requires explicit navigation.
                self.index = usize::from(!models.is_empty());
            }
            return true;
        }
        false
    }

    pub(in crate::settings) fn accept_models(&mut self, models: &[Value], partial: bool) {
        let dir = &mut self.accounts.custom;
        dir.metadata = models.to_vec();
        dir.last = Some(Instant::now());
        if partial {
            self.message = "Incomplete catalog. Some details or models may be missing.".into();
        }
    }

    pub(crate) fn catalog_refresh_due(&mut self, now: Instant) -> Option<Value> {
        if self.waiting
            || self.tab != 2
            || !matches!(self.accounts.page, Page::Models)
            || self.custom_provider().is_none()
            || now.saturating_duration_since(self.accounts.custom.last?) < Duration::from_secs(60)
        {
            return None;
        }
        self.accounts.custom.last = Some(now);
        Some(json!({"op":"connect","provider":self.provider,"refresh":true}))
    }

    pub(super) fn refresh_models(&mut self) -> Action {
        if self.custom_provider().is_none() {
            return Action::None;
        }
        self.accounts.custom.last = Some(Instant::now());
        Action::Request(json!({
            "op": "connect",
            "provider": self.provider,
            "refresh": true,
            "manual_reload": true
        }))
    }

    pub(in crate::settings) fn accept_field(&mut self, field: Field, value: String) {
        let Some(d) = &mut self.accounts.custom.draft else {
            return;
        };
        let text = value.trim().to_owned();
        match field {
            Field::Label => d.label = text,
            Field::Address => {
                if d.base != text {
                    d.key.clear();
                }
                d.base = text;
            }
            Field::Manual => d.manual = text,
            Field::Key => d.key = text,
        }
        d.preview = None;
        d.overrides.clear();
        self.message.clear();
        self.index = self.index.min(self.rows().len().saturating_sub(1));
    }

    pub(super) fn custom_action(&mut self, choice: &Choice) -> Action {
        match choice {
            Choice::New | Choice::Edit | Choice::Import => {
                let draft = match choice {
                    Choice::Edit => {
                        let Some(p) = self.custom_provider() else {
                            return Action::None;
                        };
                        Draft::edit(p)
                    }
                    Choice::Import => Draft {
                        label: "My server".into(),
                        ..Default::default()
                    },
                    _ => {
                        self.provider.clear();
                        Draft::default()
                    }
                };
                self.accounts.custom.draft = Some(draft);
                self.enter_page(Page::Setup);
                if matches!(choice, Choice::Import) {
                    return Action::Request(json!({"op":"compatible_template"}));
                }
            }
            Choice::Field(field) => {
                if let Some(d) = &self.accounts.custom.draft {
                    let value = match field {
                        Field::Label => d.label.clone(),
                        Field::Address => d.base.clone(),
                        Field::Manual => d.manual.clone(),
                        Field::Key => String::new(),
                    };
                    self.entry = Some(Entry {
                        value,
                        model: false,
                        field: Some(*field),
                    });
                }
            }
            Choice::Format => {
                if let Some(d) = &mut self.accounts.custom.draft {
                    d.source = (d.source + 1) % FORMAT.len();
                    d.key.clear();
                    d.preview = None;
                    d.overrides.clear();
                }
            }
            Choice::Preview | Choice::Save => {
                let Some(d) = &self.accounts.custom.draft else {
                    return Action::None;
                };
                if d.label.trim().is_empty() || d.base.trim().is_empty() {
                    self.message = "Enter a provider name and API base first.".into();
                } else if let Some(p) = d.request(matches!(choice, Choice::Save)) {
                    return Action::Request(p);
                }
            }
            Choice::Remove => self.enter_page(Page::RemoveProvider),
            Choice::Confirm => {
                if let Some(p) = self.custom_provider() {
                    return Action::Request(
                        json!({"op":"remove_provider","provider":self.provider,"revision":p["revision"]}),
                    );
                }
            }
            Choice::Details(id) => self.open_details(id),
            Choice::SetFact(key, value) => return self.set_fact(key, value),
            Choice::Visibility(id) => {
                if let Some(draft) = &mut self.accounts.custom.draft {
                    if !draft.hidden.remove(id) {
                        draft.hidden.insert(id.clone());
                    }
                }
            }
        }
        Action::None
    }

    pub(in crate::settings::accounts) fn set_effort_model(&mut self, response: &Value) {
        let dir = &mut self.accounts.custom;
        dir.levels_configurable = response["configurable"].as_bool();
        let id = &response["model"];
        let mut row = if response["row"]["id"] == *id {
            response["row"].clone()
        } else {
            json!({"id":id})
        };
        if response["reasoning_protocol"] == "gemini" {
            row["reasoning_protocol"] = json!("gemini");
        }
        let inputs = &response["composer"]["inputs"];
        for key in ["vision", "audio", "video", "file"] {
            if row.get(key).is_none() && inputs[key]["source"] == "service" {
                row[key] = inputs[key]["value"].clone();
            }
        }
        if response["origin"] == "reported" {
            if row.get("reasoning_levels").is_none() {
                row["reasoning_levels"] = response["levels"].clone();
            }
            if row.get("reasoning_field").is_none() {
                row["reasoning_field"] = response["field"].clone();
            }
        }
        dir.metadata = vec![row];
    }

    pub(super) fn model_rows(&self, preview: bool) -> Vec<Row> {
        let metadata = &self.accounts.custom.metadata;
        if metadata.is_empty() {
            return self
                .models
                .iter()
                .map(|(id, name)| Row::new(name, id, "Start").to(Target::Model(id.clone())))
                .collect();
        }
        metadata
            .iter()
            .filter_map(|m| {
                let id = m["id"].as_str()?;
                let label = m["label"].as_str().unwrap_or(id);
                let mut hint = Vec::new();
                if let Some(n) = m["context_length"].as_u64() {
                    hint.push(format!("{n} context"));
                }
                if m["manual"] == true {
                    hint.push("Manual ID".into());
                }
                for (key, caption) in FLAGS {
                    if m[key] == true {
                        hint.push(caption.into());
                    }
                }
                if m["chat"] == false {
                    hint.push("Not a text chat model".into());
                }
                if label != id || hint.is_empty() {
                    hint.push(id.into());
                }
                let hint = hint.join(" · ");
                Some(if preview || m["chat"] == false {
                    let hidden = preview
                        && self
                            .accounts
                            .custom
                            .draft
                            .as_ref()
                            .is_some_and(|d| d.hidden.contains(id));
                    action(
                        label,
                        &hint,
                        if hidden { "Hidden" } else { "Details" },
                        Choice::Details(id.into()),
                    )
                } else {
                    Row::new(label, &hint, "Start").to(Target::Model(id.into()))
                })
            })
            .collect()
    }

    pub(super) fn custom_rows(&self) -> Vec<Row> {
        let dir = &self.accounts.custom;
        let cancel =
            || Row::new("Cancel", "Return to the previous page.", "Back").to(Target::Cancel);
        match &self.accounts.page {
            Page::Details(id) => {
                let model = self.detail_model(id);
                let mut rows = self.detail_header(id);
                if let Some(draft) = &dir.draft {
                    rows.push(
                        Row::switch(
                            "Show in model picker",
                            "Changes take effect when you save the provider.",
                            !draft.hidden.contains(id),
                        )
                        .to(Target::Custom(Choice::Visibility(id.clone()))),
                    );
                }
                if self.has_editor() {
                    self.add_override_rows(&mut rows, id, model);
                }
                for (field, title) in [
                    ("context_length", "Context window"),
                    ("max_input_tokens", "Maximum input"),
                    ("max_output_tokens", "Maximum output"),
                ] {
                    rows.push(Row::new(
                        title,
                        "Tokens",
                        &model[field]
                            .as_u64()
                            .map_or_else(|| "Unknown".into(), |n| n.to_string()),
                    ));
                }
                for (field, title) in [
                    ("input_modalities", "Input formats"),
                    ("output_modalities", "Output formats"),
                ] {
                    let names = model[field]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let names = if names.is_empty() { "Unknown" } else { &names };
                    rows.push(Row::new(title, names, names));
                }
                for (key, title) in FLAGS {
                    if self.has_editor() && overrides::editable(key) {
                        continue;
                    }
                    rows.push(Row::new(
                        title,
                        "",
                        match model[key].as_bool() {
                            Some(true) => "Yes",
                            Some(false) => "No",
                            None => "Unknown",
                        },
                    ));
                }
                rows.push(
                    Row::new("Back", "Return to the previous page.", "Back").to(Target::Cancel),
                );
                rows
            }
            Page::RemoveProvider => vec![
                cancel(),
                action(
                    "Remove provider and keys",
                    "Previous conversations will need a new connection.",
                    "Remove",
                    Choice::Confirm,
                ),
            ],
            Page::Review => {
                let replace = dir
                    .draft
                    .as_ref()
                    .and_then(|d| d.preview.as_ref())
                    .is_some_and(|v| v["replace"] == true);
                let mut rows = vec![if replace {
                    action(
                        "Replace provider and remove old keys",
                        "Existing chats will need a new connection.",
                        "Replace",
                        Choice::Save,
                    )
                } else {
                    action(
                        "Save provider",
                        "Save these settings without starting a conversation.",
                        "Save",
                        Choice::Save,
                    )
                }];
                rows.extend(self.model_rows(true));
                rows
            }
            _ => {
                let Some(d) = &dir.draft else {
                    return vec![cancel()];
                };
                let field = |f: Field, hint: &str| {
                    action(
                        f.label(),
                        if hint.is_empty() { f.hint() } else { hint },
                        "Edit",
                        Choice::Field(f),
                    )
                };
                let mut rows = vec![
                    field(Field::Label, &d.label),
                    field(Field::Address, &d.base),
                    action(
                        "Catalog format",
                        "Standard, Ollama or LM Studio",
                        FORMAT_NAME[d.source],
                        Choice::Format,
                    ),
                ];
                if d.reuse() {
                    rows.push(Row::new(
                        "Access",
                        "Manage accounts on the provider page.",
                        "Unchanged",
                    ));
                } else {
                    rows.push(field(
                        Field::Key,
                        if d.key.is_empty() {
                            "Leave empty for a public or local server."
                        } else {
                            "Key entered. Preview sends it only to this address."
                        },
                    ));
                }
                rows.push(field(Field::Manual, &d.manual));
                rows.push(action(
                    "Preview models",
                    "Read the catalog without sending a prompt.",
                    "Preview",
                    Choice::Preview,
                ));
                rows
            }
        }
    }
}

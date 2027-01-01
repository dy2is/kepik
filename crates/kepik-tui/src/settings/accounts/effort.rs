//! The server owns every session effort choice, including the default.
use super::*;
use crate::state::{ComposerEffort, ComposerMetadata};

#[derive(Debug, Clone, Default)]
pub(super) struct Picker {
    model: String,
    levels: Vec<String>,
    selected: String,
    configurable: bool,
    origin: String,
    /// The level that Auto stands for, when the daemon knows it.
    default: Option<String>,
}

pub(super) fn choice_label(code: &str) -> &str {
    match code {
        "default" => "Auto",
        "off" => "Decided by the model",
        "none" => "No reasoning",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Very high",
        "max" => "Maximum",
        "on" => "Reasoning on",
        listed => listed,
    }
}

fn choices(reply: &Value) -> Vec<String> {
    let legacy = reply.get("choices").is_none();
    let mut list = Vec::new();
    if legacy && reply["supported"] == true {
        list.extend(["default".into(), "off".into()]);
    }
    let source = if legacy { "levels" } else { "choices" };
    for name in reply[source]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !name.is_empty()
            && name.len() <= 64
            && name.chars().all(|c| c.is_ascii_graphic())
            && !list.iter().any(|entry| entry == name)
        {
            list.push(name.into());
        }
    }
    list
}

impl Settings {
    pub(crate) fn open_effort(&mut self) {
        self.accounts.page = Page::Effort;
        self.accounts.effort = Some(Picker::default());
        self.message = "Loading reasoning levels...".into();
    }

    pub(in crate::settings) fn effort_open(&self) -> bool {
        self.accounts.effort.is_some()
    }

    pub(super) fn effort_model(&self) -> &str {
        self.accounts.effort.as_ref().map_or("", |p| &p.model)
    }

    pub(in crate::settings) fn effort_subtitle(&self) -> &str {
        if matches!(self.accounts.page, Page::Details(_)) {
            return self.effort_model();
        }
        match self.accounts.effort.as_ref().map(|p| p.origin.as_str()) {
            Some("reported") => "Levels reported by the service",
            Some("verified") => "Verified levels",
            Some("standard") => "Standard levels. The service did not list its own.",
            Some("manual") => "Levels set by you",
            _ => "Session settings",
        }
    }

    pub(super) fn effort_rows(&self) -> Vec<Row> {
        let picker = self.accounts.effort.as_ref().expect("effort page");
        let mut rows = vec![];
        for name in &picker.levels {
            let hint = match name.as_str() {
                "default" => "Use what this model and connection use by default.",
                "off" => "Leave the effort field out of the request.",
                "none" => "Explicitly ask for no reasoning.",
                _ => "Request this level on the next turn.",
            };
            let value = if picker.selected == *name {
                "Selected"
            } else {
                ""
            };
            let known = picker.default.as_deref().filter(|_| name == "default");
            let label = match known {
                Some(level) => format!("Auto ({})", choice_label(level)),
                None => choice_label(name).to_owned(),
            };
            rows.push(Row::new(&label, hint, value).to(Target::Effort(name.clone())));
        }
        if picker.configurable {
            rows.push(
                Row::new(
                    "Set reasoning levels...",
                    "Change which levels this model offers across conversations.",
                    "Edit",
                )
                .to(Target::Configure),
            );
        }
        if rows.is_empty() {
            rows.push(Row::new(
                "No levels available",
                "This route does not offer a choice.",
                "",
            ));
        }
        rows
    }

    pub(super) fn configure_effort(&mut self) -> Action {
        let id = self.effort_model().to_owned();
        self.open_details(&id);
        Action::Request(json!({"op":"status"}))
    }

    pub(crate) fn send_effort(
        &mut self,
        client: &mut crate::daemon_client::DaemonClient,
        session: &str,
        model: Option<&str>,
        level: Option<String>,
    ) -> Option<Value> {
        let mut params = json!({"session_id": session});
        if let Some(level) = level {
            if model != Some(self.effort_model()) {
                self.message = "Model changed. Reopen /effort.".into();
                return None;
            }
            params["effort"] = json!(level);
            self.message = "Saving effort...".into();
        }
        match client.send_request("reasoning", params) {
            Ok(id) => {
                self.waiting = true;
                Some(id)
            }
            Err(_) => {
                self.message = "Connection unavailable. Try again.".into();
                None
            }
        }
    }

    /// An acknowledged change still applies when the user closed the picker
    /// while the request was in flight.
    pub(crate) fn update_composer(
        result: &Value,
        session: &str,
        model: &str,
        composer: &mut Option<ComposerMetadata>,
    ) {
        let reply = result
            .get("reasoning")
            .filter(|item| item.is_object())
            .unwrap_or(result);
        if model.is_empty() || reply["model"] != model || reply["session_id"] != session {
            return;
        }
        if let Some(current) = composer {
            if let Some(updated) = crate::reducer::parse_composer_metadata(result, model)
                .filter(|metadata| metadata.model_revision == current.model_revision)
            {
                *current = updated;
            } else if result["composer"].get("model_revision").is_none() {
                if let Some(effort) = reply.get("effort") {
                    current.planned_effort = effort.as_str().and_then(ComposerEffort::from_wire);
                }
                if let Some(inputs) =
                    crate::reducer::parse_composer_inputs(&result["composer"]["inputs"])
                {
                    current.inputs = Some(inputs);
                }
            }
        }
    }

    /// The daemon sends its new state when another client changes the level or
    /// when the service facts arrive. A choice in flight has its own reply.
    pub(crate) fn live_reasoning(view: &mut crate::state::ViewState, state: &Value, session: &str) {
        let model = view.model.clone().unwrap_or_default();
        Self::update_composer(state, session, &model, &mut view.composer);
        let Some(settings) = view.settings.as_mut().filter(|settings| {
            matches!(settings.accounts.page, Page::Effort)
                && !settings.waiting
                && settings.effort_model() == model
                && state["model"] == model
                && state["session_id"] == session
        }) else {
            return;
        };
        let level = |settings: &Self| match settings.rows().get(settings.index)?.target {
            Target::Effort(ref name) => Some(name.clone()),
            _ => None,
        };
        let kept = level(settings);
        settings.receive_reasoning(state, session, Some(&model), &mut view.composer);
        let mut rows = settings.rows().into_iter();
        if let Some(index) = kept.and_then(|kept| {
            rows.position(|row| matches!(row.target, Target::Effort(name) if name == kept))
        }) {
            settings.index = index;
        }
    }

    // Only the standalone reasoning RPC returns a session id without
    // requesting a session switch. Keep those replies out of update().
    pub(crate) fn receive_reasoning(
        &mut self,
        result: &Value,
        session: &str,
        model: Option<&str>,
        composer: &mut Option<ComposerMetadata>,
    ) -> bool {
        let direct = matches!(self.accounts.page, Page::Effort);
        let reply = if direct { result } else { &result["reasoning"] };
        if !direct && reply.is_null() {
            return false;
        }
        let Some(model) = model
            .filter(|id| !id.is_empty() && reply["model"] == *id && reply["session_id"] == session)
        else {
            if direct {
                self.message = "Session or model changed. Reopen /effort.".into();
                self.accounts.effort = Some(Picker::default());
                self.index = 0;
            }
            return direct;
        };
        Self::update_composer(result, session, model, composer);
        if self.effort_open() {
            let selected = reply["override"].as_str().unwrap_or("default").to_owned();
            let levels = choices(reply);
            if direct {
                self.set_effort_model(reply);
                self.provider = match reply["provider"].as_str() {
                    Some("") => "compatible",
                    Some(id) => id,
                    None => "",
                }
                .into();
                self.index = levels
                    .iter()
                    .position(|name| name == &selected)
                    .unwrap_or_default();
                self.message.clear();
            }
            let default = reply["default"]
                .as_str()
                .or_else(|| reply["effort"].as_str().filter(|_| selected == "default"))
                .filter(|level| !matches!(*level, "" | "default" | "off"));
            self.accounts.effort = Some(Picker {
                default: default.map(str::to_owned),
                model: model.into(),
                levels,
                selected,
                configurable: reply["configurable"] == true && !self.provider.is_empty(),
                origin: reply["origin"].as_str().unwrap_or_default().into(),
            });
        }
        direct
    }
}

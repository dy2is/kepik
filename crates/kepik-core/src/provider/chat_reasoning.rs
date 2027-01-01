//! Reasoning levels a person can pick, on Chat Completions services and Gemini.
//!
//! Every Chat service names its levels and its request field differently. The
//! facts come from its model list or from the person, never from a model name.
//! Gemini has one field and a documented table of exact model IDs.
use super::{ProviderClient, ProviderError, ProviderProtocol};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// A level a service can list. The order is the one people see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningLevel {
    /// Reasoning explicitly turned off. Omitting the field is not the same.
    None,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
    /// For services that only switch reasoning on or off.
    On,
}

impl ReasoningLevel {
    pub const STANDARD: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::On => "on",
        }
    }

    /// Unknown words are dropped. They must never be echoed to a client.
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "disabled" => Self::None,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" | "x-high" | "extra_high" | "extra-high" => Self::XHigh,
            "max" | "maximum" => Self::Max,
            "on" | "enabled" => Self::On,
            _ => return None,
        })
    }
}

/// Request field that carries the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningField {
    /// The field of the Chat Completions API itself.
    #[default]
    ReasoningEffort,
    /// `reasoning: {effort}`
    Reasoning,
    /// `thinking: {type: enabled | disabled}`
    Thinking,
    /// `enable_thinking: true | false`
    EnableThinking,
    /// Gemini `thinkingConfig.thinkingLevel`. Never a choice for a Chat service.
    ThinkingLevel,
}

impl ReasoningField {
    pub fn name(self) -> &'static str {
        match self {
            Self::ReasoningEffort => "reasoning_effort",
            Self::Reasoning => "reasoning",
            Self::Thinking => "thinking",
            Self::EnableThinking => "enable_thinking",
            Self::ThinkingLevel => "thinkingLevel",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::ReasoningEffort,
            Self::Reasoning,
            Self::Thinking,
            Self::EnableThinking,
        ]
        .into_iter()
        .find(|field| field.name() == name)
    }

    pub fn accepts(self, level: ReasoningLevel) -> bool {
        match self {
            Self::ReasoningEffort => level != ReasoningLevel::On,
            Self::Reasoning => true,
            Self::Thinking | Self::EnableThinking => {
                matches!(level, ReasoningLevel::None | ReasoningLevel::On)
            }
            // Google has no off switch on the models that take a level.
            Self::ThinkingLevel => {
                (ReasoningLevel::Minimal..=ReasoningLevel::XHigh).contains(&level)
            }
        }
    }

    fn body(self, level: ReasoningLevel) -> Map<String, Value> {
        let on = level != ReasoningLevel::None;
        let value = match self {
            Self::ReasoningEffort | Self::ThinkingLevel => json!(level.name()),
            Self::Reasoning if level == ReasoningLevel::On => json!({"enabled": true}),
            Self::Reasoning => json!({"effort": level.name()}),
            Self::Thinking => json!({"type": if on { "enabled" } else { "disabled" }}),
            Self::EnableThinking => json!(on),
        };
        Map::from_iter([(self.name().to_owned(), value)])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningOrigin {
    /// The service documents them for this exact model.
    Verified,
    /// The service lists the levels.
    Reported,
    /// The service says the model reasons without listing levels.
    Standard,
    /// The person set them.
    Manual,
}

impl ReasoningOrigin {
    pub fn name(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Reported => "reported",
            Self::Standard => "standard",
            Self::Manual => "manual",
        }
    }
}

/// The levels one model accepts and how to ask for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasoningControl {
    field: ReasoningField,
    levels: Vec<ReasoningLevel>,
    default: Option<ReasoningLevel>,
    origin: ReasoningOrigin,
}

impl ReasoningControl {
    /// Keeps only the levels the field can carry. `None` if nothing is left.
    pub fn new(
        field: ReasoningField,
        levels: impl IntoIterator<Item = ReasoningLevel>,
        default: Option<ReasoningLevel>,
        origin: ReasoningOrigin,
    ) -> Option<Self> {
        let mut levels: Vec<_> = levels.into_iter().filter(|l| field.accepts(*l)).collect();
        levels.sort_unstable();
        levels.dedup();
        let default = default.filter(|level| levels.contains(level));
        (!levels.is_empty()).then_some(Self {
            field,
            levels,
            default,
            origin,
        })
    }

    /// Read back the fields [`Self::describe`] writes in a model row.
    pub fn from_row(row: &Value) -> Option<Self> {
        let levels = row["reasoning_levels"].as_array()?;
        Self::new(
            row["reasoning_field"]
                .as_str()
                .and_then(ReasoningField::parse)
                .unwrap_or_default(),
            levels
                .iter()
                .filter_map(|v| ReasoningLevel::parse(v.as_str()?)),
            row["reasoning_default"]
                .as_str()
                .and_then(ReasoningLevel::parse),
            match row["reasoning_origin"].as_str() {
                Some("verified") => ReasoningOrigin::Verified,
                Some("manual") => ReasoningOrigin::Manual,
                Some("standard") => ReasoningOrigin::Standard,
                _ => ReasoningOrigin::Reported,
            },
        )
    }

    pub fn describe(&self, row: &mut Value) {
        row["reasoning_levels"] = json!(self.levels);
        // People only choose between the fields of Chat services.
        if self.field != ReasoningField::ThinkingLevel {
            row["reasoning_field"] = json!(self.field.name());
        }
        row["reasoning_origin"] = json!(self.origin.name());
        if let Some(level) = self.default {
            row["reasoning_default"] = json!(level.name());
        }
    }

    /// The same levels on a Gemini connection, or `None` if none can be sent.
    pub fn for_gemini(self) -> Option<Self> {
        Self::new(
            ReasoningField::ThinkingLevel,
            self.levels,
            self.default,
            self.origin,
        )
    }

    pub fn field(&self) -> ReasoningField {
        self.field
    }
    pub fn levels(&self) -> &[ReasoningLevel] {
        &self.levels
    }
    pub fn default_level(&self) -> Option<ReasoningLevel> {
        self.default
    }
    pub fn origin(&self) -> ReasoningOrigin {
        self.origin
    }

    /// The level to send for a saved choice. `default`, `off` and anything
    /// this model does not list leave the request without the field.
    pub fn select(&self, selection: Option<&str>) -> Option<ReasoningLevel> {
        let selection = selection.filter(|s| !matches!(*s, "default" | "off"))?;
        ReasoningLevel::parse(selection).filter(|level| self.levels.contains(level))
    }
}

impl ProviderClient {
    /// Bind the levels of one exact model to this connection. `None` says it
    /// has none, even where Google documents some.
    pub fn with_chat_reasoning(
        mut self,
        model: &str,
        control: impl Into<Option<ReasoningControl>>,
    ) -> Self {
        self.chat_reasoning = Some((model.to_owned(), control.into()));
        self
    }

    /// Levels bound by the caller win over the documented Gemini table.
    pub fn chat_reasoning(&self, model: &str) -> Option<&ReasoningControl> {
        match &self.chat_reasoning {
            Some((id, control)) if id == model => control.as_ref(),
            _ => (self.resolved_protocol(model).ok()? == ProviderProtocol::Gemini)
                .then(|| super::gemini::documented_levels(model))?,
        }
    }

    pub(super) fn chat_reasoning_body(
        &self,
        model: &str,
        level: ReasoningLevel,
    ) -> Result<Map<String, Value>, ProviderError> {
        self.chat_reasoning(model)
            .filter(|control| control.levels.contains(&level))
            .map(|control| control.field.body(level))
            .ok_or_else(|| {
                ProviderError::Configuration(
                    "This model does not list the selected reasoning level. Choose another level."
                        .into(),
                )
            })
    }
}

/// Levels from one entry of a service's model list. A list of levels says
/// more than a plain flag: some proxies send `false` for "unknown".
pub(super) fn reported(raw: &Value, reasons: Option<bool>) -> Option<ReasoningControl> {
    let caps = &raw["capabilities"];
    // Generic words such as `levels` only count inside a reasoning object.
    let own = [
        &raw["reasoning"],
        &raw["thinking"],
        &raw["reasoning_effort"],
        &raw["effort"],
        &caps["reasoning"],
        &caps["thinking"],
        &caps["reasoning_effort"],
        &caps["effort"],
        &raw["model_info"]["reasoning"],
        &raw["metadata"]["reasoning"],
        &raw["supported_parameters"]["reasoning_effort"],
    ];
    let shared = [
        raw,
        caps,
        &raw["features"],
        &raw["model_info"],
        &raw["metadata"],
        &raw["architecture"],
        &raw["top_provider"],
    ];
    const LISTS: &[&str] = &[
        "supported_reasoning_efforts",
        "supported_reasoning_levels",
        "supported_reasoning_effort",
        "reasoning_efforts",
        "reasoning_effort_levels",
        "reasoning_effort_options",
        "reasoning_levels",
        "reasoning_effort",
    ];
    const OWN_LISTS: &[&str] = &[
        "supported_efforts",
        "supported_levels",
        "allowed_options",
        "effort_levels",
        "efforts",
        "levels",
        "effort",
        "options",
        "values",
        "enum",
    ];
    let named = shared
        .iter()
        .flat_map(|v| LISTS.iter().map(|key| &v[*key]))
        .chain(
            own.iter()
                .flat_map(|v| LISTS.iter().chain(OWN_LISTS).map(|key| &v[*key])),
        )
        .chain(own);
    let mut levels = named
        .filter_map(level_list)
        .find(|list| !list.is_empty())
        .unwrap_or_default();
    if levels.is_empty() {
        levels = litellm_levels(&raw["model_info"]);
    }

    const DEFAULTS: &[&str] = &["default_reasoning_effort", "default_reasoning_level"];
    const OWN_DEFAULTS: &[&str] = &["default_effort", "default_level", "default"];
    let default = shared
        .iter()
        .flat_map(|v| DEFAULTS.iter().map(|key| &v[*key]))
        .chain(
            own.iter()
                .flat_map(|v| DEFAULTS.iter().chain(OWN_DEFAULTS).map(|key| &v[*key])),
        )
        .find_map(|v| ReasoningLevel::parse(v.as_str()?));

    let field = [
        ReasoningField::ReasoningEffort,
        ReasoningField::Reasoning,
        ReasoningField::EnableThinking,
        ReasoningField::Thinking,
    ]
    .into_iter()
    .find(|field| parameter(raw, field.name()));

    if !levels.is_empty() {
        let field = field.filter(|field| levels.iter().any(|level| field.accepts(*level)));
        return ReasoningControl::new(
            field.unwrap_or(if levels == [ReasoningLevel::None, ReasoningLevel::On] {
                ReasoningField::Reasoning
            } else {
                ReasoningField::default()
            }),
            levels,
            default,
            ReasoningOrigin::Reported,
        );
    }
    if reasons == Some(false) || (reasons.is_none() && field.is_none()) {
        return None;
    }
    let field = field.unwrap_or_default();
    let levels = if field.accepts(ReasoningLevel::Low) {
        ReasoningLevel::STANDARD.to_vec()
    } else {
        vec![ReasoningLevel::None, ReasoningLevel::On]
    };
    ReasoningControl::new(field, levels, default, ReasoningOrigin::Standard)
}

/// `["low"]`, `[true, "low"]`, `[{"effort":"low"}]` or
/// `{"low":{"supported":true}}`.
fn level_list(value: &Value) -> Option<Vec<ReasoningLevel>> {
    let mut levels: Vec<_> = match value {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                if let Some(on) = item.as_bool() {
                    return Some(if on {
                        ReasoningLevel::On
                    } else {
                        ReasoningLevel::None
                    });
                }
                let word = item.as_str().or_else(|| {
                    ["effort", "level", "id", "value", "name"]
                        .iter()
                        .find_map(|key| item[*key].as_str())
                })?;
                ReasoningLevel::parse(word)
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .filter(|(_, v)| **v == true || v["supported"] == true)
            // `enabled: true` is a setting of the object, not a level.
            .filter(|(key, _)| !matches!(key.as_str(), "enabled" | "disabled" | "default"))
            .filter_map(|(key, _)| ReasoningLevel::parse(key))
            .collect(),
        _ => return None,
    };
    levels.sort_unstable();
    levels.dedup();
    Some(levels)
}

fn litellm_levels(info: &Value) -> Vec<ReasoningLevel> {
    let mut levels: Vec<_> = ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        .iter()
        .filter(|name| info[format!("supports_{name}_reasoning_effort")] == true)
        .filter_map(|name| ReasoningLevel::parse(name))
        .collect();
    // LiteLLM flags only the unusual levels.
    if !levels.is_empty() {
        levels.extend(ReasoningLevel::STANDARD);
        levels.sort_unstable();
        levels.dedup();
    }
    levels
}

fn parameter(raw: &Value, name: &str) -> bool {
    [
        &raw["supported_parameters"],
        &raw["supported_openai_params"],
        &raw["model_info"]["supported_openai_params"],
        &raw["supported_params"],
    ]
    .into_iter()
    .any(|list| match list {
        Value::Array(items) => items.iter().any(|item| item == name),
        Value::Object(map) => map.get(name).is_some_and(|v| *v != false),
        _ => false,
    })
}

#[cfg(test)]
mod tests;

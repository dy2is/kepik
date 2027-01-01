//! What the person says about a model, by provider and exact model ID.
//!
//! Kept apart from the service's own facts, so returning to Auto shows them
//! again, and from the encrypted accounts, so a bad entry never locks one.
use super::*;
use kepik_core::provider::chat_reasoning::{
    ReasoningControl, ReasoningField, ReasoningLevel, ReasoningOrigin,
};
use kepik_core::provider::is_valid_catalog_model_id;

const FILE: &str = "model-overrides.json";
const LOCK: &str = "model-overrides";
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_MODELS: usize = 2000;
const FACTS: [&str; 6] = ["vision", "video", "audio", "file", "tools", "reasoning"];
const LEVEL_KEYS: [&str; 4] = [
    "reasoning_levels",
    "reasoning_default",
    "reasoning_field",
    "reasoning_origin",
];

pub(super) type Table = BTreeMap<String, BTreeMap<String, ModelOverride>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::daemon) struct ModelOverride {
    facts: BTreeMap<&'static str, bool>,
    levels: Vec<ReasoningLevel>,
    field: Option<ReasoningField>,
}

pub(super) fn clear_levels(row: &mut Value) {
    if let Some(fields) = row.as_object_mut() {
        for key in LEVEL_KEYS {
            fields.remove(key);
        }
    }
}

/// The launch endpoint and the "Compatible API" connection are one service.
pub(super) fn slot(provider: &str) -> &str {
    if provider.is_empty() {
        "compatible"
    } else {
        provider
    }
}

fn bad() -> io::Error {
    invalid("Check the model settings.")
}

impl ModelOverride {
    pub fn fact(&self, name: &str) -> Option<bool> {
        self.facts.get(name).copied()
    }

    pub fn sets_reasoning(&self) -> bool {
        !self.levels.is_empty() || self.field.is_some() || self.facts.contains_key("reasoning")
    }

    fn is_empty(&self) -> bool {
        self.facts.is_empty() && self.levels.is_empty() && self.field.is_none()
    }

    /// Absent keys stay as they are. `null` returns a key to Auto.
    pub fn apply(&mut self, change: &Value) -> io::Result<()> {
        for (key, value) in change.as_object().ok_or_else(bad)? {
            if let Some(name) = FACTS.iter().find(|name| *name == key) {
                match value {
                    Value::Null => self.facts.remove(name),
                    Value::Bool(on) => self.facts.insert(name, *on),
                    _ => return Err(bad()),
                };
            } else if key == "reasoning_levels" {
                self.levels = match value {
                    Value::Null => Vec::new(),
                    Value::Array(items) => {
                        let mut levels = items
                            .iter()
                            .map(|v| v.as_str().and_then(ReasoningLevel::parse).ok_or_else(bad))
                            .collect::<io::Result<Vec<_>>>()?;
                        levels.sort_unstable();
                        levels.dedup();
                        if levels.is_empty() {
                            return Err(invalid("Choose at least one reasoning level."));
                        }
                        levels
                    }
                    _ => return Err(bad()),
                };
            } else if key == "reasoning_field" {
                self.field = match value {
                    Value::Null => None,
                    value => Some(
                        value
                            .as_str()
                            .and_then(ReasoningField::parse)
                            .ok_or_else(bad)?,
                    ),
                };
            } else {
                return Err(bad());
            }
        }
        if let Some(field) = self.field {
            let compatible =
                ReasoningControl::new(field, self.levels.clone(), None, ReasoningOrigin::Manual);
            if compatible
                .as_ref()
                .map_or(0, |control| control.levels().len())
                != self.levels.len()
            {
                return Err(invalid(
                    "This request field cannot carry the selected reasoning levels.",
                ));
            }
        }
        Ok(())
    }

    fn json(&self) -> Value {
        let mut own = json!(self.facts);
        if !self.levels.is_empty() {
            own["reasoning_levels"] = json!(self.levels);
        }
        if let Some(field) = self.field {
            own["reasoning_field"] = json!(field.name());
        }
        own
    }

    /// Levels in force for a row that still holds the service's own facts.
    fn reasoning(&self, row: &Value) -> Option<ReasoningControl> {
        let reported = ReasoningControl::from_row(row);
        if !self.sets_reasoning() {
            return reported;
        }
        if self.fact("reasoning") == Some(false) {
            return None;
        }
        // A yes/no flag cannot establish which Gemini levels are accepted.
        if self.levels.is_empty() && row["reasoning_protocol"] == "gemini" {
            return reported;
        }
        if self.levels.is_empty() && self.field.is_none() && reported.is_some() {
            return reported;
        }
        let field = self.field.unwrap_or_else(|| {
            let suggested = reported
                .as_ref()
                .map(ReasoningControl::field)
                .unwrap_or_default();
            if self.levels.is_empty()
                || ReasoningControl::new(
                    suggested,
                    self.levels.clone(),
                    None,
                    ReasoningOrigin::Manual,
                )
                .is_some_and(|control| control.levels().len() == self.levels.len())
            {
                suggested
            } else if self.levels.contains(&ReasoningLevel::On) {
                ReasoningField::Reasoning
            } else {
                ReasoningField::ReasoningEffort
            }
        });
        let levels = if !self.levels.is_empty() {
            self.levels.clone()
        } else if matches!(
            field,
            ReasoningField::Thinking | ReasoningField::EnableThinking
        ) {
            vec![ReasoningLevel::None, ReasoningLevel::On]
        } else if let Some(reported) = &reported {
            reported.levels().to_vec()
        } else {
            ReasoningLevel::STANDARD.to_vec()
        };
        let default = reported.and_then(|r| r.default_level());
        ReasoningControl::new(field, levels, default, ReasoningOrigin::Manual)
    }

    /// Put the person's choices over a copy of the service's row. The row
    /// also keeps what the service said for each of them.
    pub fn project(&self, row: &mut Value) {
        let control = self.reasoning(row);
        let Some(fields) = row.as_object_mut() else {
            return;
        };
        let mut reported = Map::new();
        let mut keep = |fields: &Map<String, Value>, key: &str| {
            reported.insert(key.into(), fields.get(key).cloned().unwrap_or(Value::Null));
        };
        for (name, on) in &self.facts {
            keep(fields, name);
            fields.insert((*name).into(), json!(on));
        }
        if self.sets_reasoning() {
            for key in LEVEL_KEYS {
                keep(fields, key);
                fields.remove(key);
            }
            if control.is_some() && self.fact("reasoning").is_none() {
                keep(fields, "reasoning");
                fields.insert("reasoning".into(), json!(true));
            }
        }
        fields.insert("overrides".into(), self.json());
        fields.insert("reported".into(), Value::Object(reported));
        if let Some(control) = control {
            control.describe(row);
        }
    }
}

pub(super) fn load(home: &Path) -> io::Result<Table> {
    // A default `Settings` has no state directory.
    if home.as_os_str().is_empty() {
        return Ok(Table::new());
    }
    let path = home.join(FILE);
    let info = match std::fs::symlink_metadata(&path) {
        Ok(info) => info,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Table::new()),
        Err(e) => return Err(e),
    };
    if !info.is_file() || info.len() > MAX_BYTES {
        return Err(bad());
    }
    let root: Value = serde_json::from_slice(&std::fs::read(path)?).map_err(|_| bad())?;
    let mut table = Table::new();
    for (provider, models) in root["models"].as_object().ok_or_else(bad)? {
        for (model, own) in models.as_object().ok_or_else(bad)? {
            let mut entry = ModelOverride::default();
            // One entry from another version must not hide the others.
            if is_valid_catalog_model_id(model) && entry.apply(own).is_ok() && !entry.is_empty() {
                table
                    .entry(provider.clone())
                    .or_default()
                    .insert(model.clone(), entry);
            }
        }
    }
    Ok(table)
}

/// The last table read. One request asks for it several times.
#[derive(Default)]
pub(super) struct Cached {
    version: Option<(std::time::SystemTime, u64)>,
    table: Arc<Table>,
}

impl Cached {
    pub fn read(&mut self, home: &Path) -> Arc<Table> {
        // Two writes within one tick of the file clock look the same, so a
        // file that has just changed is always read again.
        let version = std::fs::symlink_metadata(home.join(FILE))
            .and_then(|info| Ok((info.modified()?, info.len())))
            .ok()
            .filter(|(at, _)| at.elapsed().is_ok_and(|age| age.as_secs() >= 2));
        if version.is_none() || version != self.version {
            self.table = Arc::new(load(home).unwrap_or_default());
            self.version = version;
        }
        self.table.clone()
    }
}

/// Change the file under a lock shared by every Kepik window.
fn update<T>(home: &Path, change: impl FnOnce(&mut Table) -> io::Result<T>) -> io::Result<T> {
    use std::io::Write as _;
    let _lock = vault::try_lock_bounded(home, LOCK, std::time::Duration::from_millis(500))?;
    // An unreadable file is never replaced: it may hold recoverable choices.
    let mut table = load(home).map_err(|_| invalid(UNREADABLE))?;
    let before = table.clone();
    let result = change(&mut table)?;
    if table == before {
        return Ok(result);
    }
    if table.values().map(BTreeMap::len).sum::<usize>() > MAX_MODELS {
        return Err(invalid("Too many models have their own settings."));
    }
    let bytes = serde_json::to_vec_pretty(&json!({"models": public(&table)}))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Too many models have their own settings."));
    }
    let tmp = home.join(format!(".model-overrides.{}.tmp", uuid::Uuid::new_v4()));
    let written = std::fs::File::create_new(&tmp)
        .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, home.join(FILE)));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map(|()| result)
}

pub(super) const UNREADABLE: &str =
    "Kepik cannot read model-overrides.json, so your model settings are ignored. Fix or remove that file.";

pub(super) fn public(table: &Table) -> Value {
    Value::Object(
        table
            .iter()
            .map(|(provider, models)| {
                let models = models.iter().map(|(id, own)| (id.clone(), own.json()));
                (provider.clone(), Value::Object(models.collect()))
            })
            .collect(),
    )
}

/// Parse the `{"<model id>": {...}}` map of a provider being saved.
pub(super) fn parse(changes: &Value) -> io::Result<Vec<(String, Value)>> {
    let mut parsed = Vec::new();
    for (model, change) in changes.as_object().ok_or_else(bad)? {
        if !is_valid_catalog_model_id(model) {
            return Err(invalid("Check the model ID."));
        }
        ModelOverride::default().apply(change)?;
        parsed.push((model.clone(), change.clone()));
    }
    Ok(parsed)
}

pub(super) fn set(home: &Path, provider: &str, changes: &[(String, Value)]) -> io::Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    update(home, |table| {
        let models = table.entry(slot(provider).to_owned()).or_default();
        for (model, change) in changes {
            let entry = models.entry(model.clone()).or_default();
            entry.apply(change)?;
            if entry.is_empty() {
                models.remove(model);
            }
        }
        if models.is_empty() {
            table.remove(slot(provider));
        }
        Ok(())
    })
}

pub(super) fn forget(home: &Path, provider: &str) -> io::Result<()> {
    if !home.join(FILE).exists() {
        return Ok(());
    }
    update(home, |table| {
        table.remove(slot(provider));
        Ok(())
    })
}

#[cfg(test)]
mod tests;

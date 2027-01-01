//! Custom Chat Completions providers belong to the paired launcher's vault.
//! A preview is an expiring confirmation of one destination and credential.
//! Editing a destination must never forward an existing key or conversation.
use super::*;
use kepik_core::provider::{is_valid_catalog_model_id, CatalogSource, DiscoveredModels};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use uuid::Uuid;

const STALE: &str = "Provider changed. Reopen it and preview the catalog again.";
const BAD_BASE: &str =
    "Enter an HTTPS API base or an HTTP loopback address, without credentials, query or fragment.";
const MISSING: &str = "Provider unavailable. Reopen Accounts & models.";

pub(super) fn is_id(id: &str) -> bool {
    id.strip_prefix("custom-")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn fresh() -> String {
    format!("custom-{}", Uuid::new_v4().simple())
}

pub(super) fn template(raw: &str, key: &str) -> io::Result<String> {
    let mut url = canonical_base(raw)?;
    if !key.is_empty() && url.contains(key) {
        return Err(invalid(BAD_BASE));
    }
    if !url.ends_with("/v1")
        && !matches!(
            url.as_str(),
            "https://api.z.ai/api/coding/paas/v4" | "https://api.z.ai/api/paas/v4"
        )
    {
        url.push_str("/v1");
    }
    canonical_base(&url)
}

pub(super) fn canonical_base(input: &str) -> io::Result<String> {
    let bad = || invalid(BAD_BASE);
    let input = input.trim();
    if input.len() > 1024
        || input.contains(['\\', '?', '#'])
        || input.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(bad());
    }
    let mut address = reqwest::Url::parse(input).map_err(|_| bad())?;
    let host = address.host_str().ok_or_else(bad)?;
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !matches!(address.scheme(), "https" | "http")
        || address.scheme() == "http" && !local
        || !address.username().is_empty()
        || address.password().is_some()
        || !input
            .split_once("://")
            .is_some_and(|(_, rest)| !rest.split('/').next().unwrap_or("").contains('@'))
    {
        return Err(bad());
    }
    if address.path().trim_matches('/').is_empty() {
        address.set_path("/v1");
    }
    let canonical = address.as_str().trim_end_matches('/');
    if canonical.len() > 1024
        || canonical.ends_with("/chat/completions")
        || canonical.ends_with("/models")
    {
        return Err(invalid(
            "Enter the API base, without /models or /chat/completions.",
        ));
    }
    Ok(canonical.into())
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Definition {
    pub label: String,
    base: String,
    source: CatalogSource,
    manual: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    hidden: BTreeSet<String>,
    pub anonymous: bool,
}

impl Definition {
    pub fn valid(&self) -> bool {
        !self.label.is_empty()
            && self.label.chars().count() <= 60
            && !self.label.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
            && canonical_base(&self.base)
                .as_ref()
                .is_ok_and(|url| url == &self.base)
            && (!self.native_catalog() || self.base.ends_with("/v1"))
            && self.manual.len() <= 64
            && self.hidden.iter().all(|id| is_valid_catalog_model_id(id))
            && self
                .manual
                .iter()
                .all(|m| is_valid_catalog_model_id(m) && require_real_model(Some(m)).is_ok())
    }

    pub fn describe(&self, id: &str, revision: Uuid) -> Value {
        let source = if self.source == CatalogSource::Detailed {
            CatalogSource::Standard
        } else {
            self.source
        };
        json!({"id":id, "custom":true, "origin":self.base, "label":self.label, "source":source,"details":self.source==CatalogSource::Detailed,
            "manual":self.manual,"anonymous":self.anonymous,"revision":revision})
    }

    fn native_catalog(&self) -> bool {
        matches!(self.source, CatalogSource::Ollama | CatalogSource::LmStudio)
    }

    fn from_request(p: &Value) -> io::Result<Self> {
        let label = p["label"].as_str().unwrap_or_default().trim().to_owned();
        let base = canonical_base(p["base_url"].as_str().unwrap_or_default())?;
        let mut source = p
            .get("source")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|_| invalid("Choose a catalog format."))?
            .unwrap_or_default();
        if source == CatalogSource::Standard && p["details"] == true {
            source = CatalogSource::Detailed;
        }
        if matches!(source, CatalogSource::Ollama | CatalogSource::LmStudio)
            && !base.ends_with("/v1")
        {
            return Err(invalid(
                "For Ollama or LM Studio, enter the server URL with /v1.",
            ));
        }
        let mut manual = Vec::new();
        if let Some(ids) = p.get("manual") {
            for id in ids
                .as_array()
                .ok_or_else(|| invalid("Check manual model IDs."))?
            {
                let id = id
                    .as_str()
                    .ok_or_else(|| invalid("Check manual model IDs."))?;
                if !manual.iter().any(|m| m == id) {
                    manual.push(id.to_owned());
                }
                if manual.len() > 64 {
                    return Err(invalid("Use up to 64 manual model IDs."));
                }
            }
        }
        let definition = Self {
            label,
            base,
            source,
            manual,
            hidden: BTreeSet::new(),
            anonymous: false,
        };
        if !definition.valid() {
            return Err(invalid(
                "Use a provider name of 1–60 characters and valid model IDs.",
            ));
        }
        Ok(definition)
    }

    fn credential<'a>(&self, pool: &'a Pool) -> io::Result<&'a str> {
        if self.anonymous && pool.accounts.is_empty() {
            return Ok("");
        }
        pool.current()
            .filter(|a| !a.exhausted)
            .and_then(profiles::Profile::key)
            .filter(|k| !k.is_empty())
            .ok_or_else(|| invalid("Select a key for this provider."))
    }

    pub fn client(&self, pool: &Pool) -> io::Result<ProviderClient> {
        ProviderClient::with_chat_base(&self.base, self.credential(pool)?)
            .map_err(|_| invalid("Check the custom API base."))
    }

    async fn discover(
        &self,
        key: &str,
        previous: &[Value],
        detail_endpoint_unsupported: bool,
    ) -> io::Result<DiscoveredModels> {
        let client =
            ProviderClient::with_chat_base(&self.base, key).map_err(|_| invalid(BAD_BASE))?;
        let mut catalog =
            match client
                .discover_chat_models_cached(self.source, previous, detail_endpoint_unsupported)
                .await
            {
                Ok(list) => list,
                Err(error) if matches!(error.http_status(), Some(401 | 403)) => {
                    return Err(catalog_access_denied())
                }
                Err(_) if !self.manual.is_empty() => DiscoveredModels {
                    partial: true,
                    ..Default::default()
                },
                Err(_) => return Err(invalid(
                    "Cannot read the model catalog. Check the API base or add a manual model ID.",
                )),
            };
        for id in &self.manual {
            if !catalog.models.iter().any(|m| m["id"] == *id) {
                catalog.models.push(json!({"id":id,"manual":true}));
            }
        }
        if catalog.models.is_empty() {
            return Err(invalid(
                "No models found. Check the key or add a manual model ID.",
            ));
        }
        Ok(catalog)
    }
}

pub(super) fn key(p: &Value) -> io::Result<&str> {
    p["key"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096 && s.bytes().all(|c| c.is_ascii_graphic()))
        .ok_or_else(|| invalid("Invalid key. Paste one line only."))
}

fn supplied(p: &Value) -> io::Result<Option<&str>> {
    if p.get("key").is_none() || p["key"] == "" {
        return Ok(None);
    }
    key(p).map(Some)
}

fn fingerprint(key: Option<&str>) -> Option<[u8; 32]> {
    key.map(|s| Sha256::digest(s).into())
}

// The nonce is public to the paired client. Only the digest of a newly
// entered key stays in this receipt, never the key or an upstream response.
pub(super) struct Preview {
    nonce: Uuid,
    created: Instant,
    id: String,
    revision: Uuid,
    active: Option<Uuid>,
    definition: Definition,
    fingerprint: Option<[u8; 32]>,
    replace: bool,
    reviewed: BTreeSet<String>,
}

fn version(p: &Value, pool: &Pool) -> io::Result<()> {
    if pool.custom.is_none() || p["revision"] != json!(pool.revision) {
        return Err(invalid(STALE));
    }
    Ok(())
}

pub(super) fn definition(pool: &Pool) -> io::Result<&Definition> {
    pool.custom.as_ref().ok_or_else(|| invalid(MISSING))
}

pub(super) fn public_models(models: &[Value]) -> Value {
    Value::Array(
        models
            .iter()
            .cloned()
            .map(|mut model| {
                if let Some(obj) = model.as_object_mut() {
                    obj.remove("digest");
                    obj.remove("detail_checked");
                    obj.remove("detail_failed");
                    obj.remove("detail_transient");
                    // The picker historically used context_length for both
                    // limits. Keep that alias out of the turn's typed data.
                    if !obj.contains_key("context_length") {
                        if let Some(input) = obj.get("max_input_tokens").cloned() {
                            obj.insert("context_length".into(), input);
                        }
                    }
                }
                model
            })
            .collect(),
    )
}

pub(super) fn native_model(model: kepik_core::model_catalog::CatalogModel) -> Value {
    let mut entry = json!({"id":model.id,"label":model.label});
    for (field, limit) in [
        ("max_input_tokens", model.max_input_tokens),
        ("max_output_tokens", model.max_output_tokens),
    ] {
        if let Some(n) = limit {
            entry[field] = json!(n);
        }
    }
    for (cap, field) in [
        ("image_input", "vision"),
        ("audio_input", "audio"),
        ("video_input", "video"),
        ("thinking", "reasoning"),
        ("tool_use", "tools"),
        ("structured_outputs", "structured_output"),
    ] {
        if let Some(enabled) = model.capabilities.get(cap) {
            entry[field] = json!(enabled);
        }
    }
    if model.capabilities.get("generation") == Some(&false) {
        entry["chat"] = json!(false);
    }
    entry
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CatalogRead {
    Open,
    Automatic,
    Reload,
}

impl Settings {
    pub(super) async fn custom_catalog(
        &self,
        id: &str,
        pool: &Pool,
        read: CatalogRead,
    ) -> io::Result<DiscoveredModels> {
        let definition = definition(pool)?;
        let key = definition.credential(pool)?;
        let (previous, detail_endpoint_unsupported) = self.cached_catalog_hint(id, pool, read);
        let mut list = definition
            .discover(key, &previous, detail_endpoint_unsupported)
            .await?;
        list.models.retain(|model| {
            model["id"]
                .as_str()
                .is_some_and(|id| !definition.hidden.contains(id))
        });
        if list.models.is_empty() {
            return Err(invalid(
                "All current models are hidden. Edit the provider to show them.",
            ));
        }
        Ok(list)
    }

    pub(super) fn route_name(&self, id: &str) -> String {
        if is_id(id) {
            return self
                .accounts
                .pool(id)
                .ok()
                .and_then(|p| p.custom)
                .map_or_else(
                    || "Custom provider".into(),
                    |c| format!("Custom · {}", c.label),
                );
        }
        name(id).into()
    }

    pub(in crate::daemon) async fn preview_custom(
        &self,
        p: &Value,
        provider: &str,
    ) -> io::Result<Value> {
        *self.preview.lock().unwrap() = None;
        let mut definition = Definition::from_request(p)?;
        let entered = supplied(p)?;
        let (id, pool) = if provider.is_empty() {
            (fresh(), Pool::default())
        } else {
            if !is_id(provider) {
                return Err(invalid(MISSING));
            }
            let pool = self.accounts.pool(provider)?;
            version(p, &pool)?;
            (provider.to_owned(), pool)
        };
        let replace = pool.custom.as_ref().is_some_and(|old| {
            old.base != definition.base
                || ((old.native_catalog() || definition.native_catalog())
                    && old.source != definition.source)
        });
        let key = if let Some(old) = pool.custom.as_ref().filter(|_| !replace) {
            if entered.is_some() {
                return Err(invalid("Use Add key to connect another account."));
            }
            definition.hidden = old.hidden.clone();
            old.credential(&pool)?
        } else {
            entered.unwrap_or_default()
        };
        if !key.is_empty()
            && [&definition.label, &definition.base]
                .into_iter()
                .chain(&definition.manual)
                .any(|value| value == key || (key.len() >= 6 && value.contains(key)))
        {
            return Err(invalid("Use the key field only for credentials."));
        }
        definition.anonymous = key.is_empty();
        let list = definition.discover(key, &[], false).await?;
        let reviewed: BTreeSet<_> = list
            .models
            .iter()
            .filter_map(|m| m["id"].as_str().map(str::to_owned))
            .collect();
        let hidden: Vec<_> = definition.hidden.intersection(&reviewed).collect();
        let nonce = Uuid::new_v4();
        let result = json!({"preview_id":nonce,"reasoning_configurable":true,"preview_models":if replace {public_models(&list.models)} else {self.project_models(&id, &list.models)},"partial":list.partial,
            "origin":definition.base,"replace":replace,"anonymous":definition.anonymous,"hidden":hidden});
        *self.preview.lock().unwrap() = Some(Preview {
            nonce,
            created: Instant::now(),
            id,
            revision: pool.revision,
            active: pool.active,
            definition,
            fingerprint: fingerprint(entered),
            replace,
            reviewed,
        });
        Ok(result)
    }

    pub(in crate::daemon) fn save_custom(&self, p: &Value) -> io::Result<Value> {
        let entered = supplied(p)?;
        let mut guard = self.preview.lock().unwrap();
        let preview = guard
            .as_ref()
            .filter(|r| {
                p["preview_id"] == json!(r.nonce)
                    && r.created.elapsed().as_secs() < 600
                    && r.fingerprint == fingerprint(entered)
                    && (!r.replace || p["replace"] == true)
            })
            .ok_or_else(|| invalid(STALE))?;
        let changes = p
            .get("overrides")
            .map(overrides::parse)
            .transpose()?
            .unwrap_or_default();
        if changes
            .iter()
            .any(|(model, _)| !preview.reviewed.contains(model))
        {
            return Err(invalid(STALE));
        }
        let mut edit = self.accounts.edit(&preview.id)?;
        if edit.pool.revision != preview.revision || edit.pool.active != preview.active {
            return Err(invalid(STALE));
        }
        let id = if preview.replace {
            edit.pool = Pool::default();
            fresh()
        } else {
            preview.id.clone()
        };
        if let Some(key) = entered {
            edit.pool.add(Credential::Key(key.into()), None)?;
        }
        let mut definition = preview.definition.clone();
        if let Some(flags) = p.get("hidden") {
            let hidden: BTreeSet<String> =
                serde_json::from_value(flags.clone()).map_err(|_| invalid(STALE))?;
            if !hidden.is_subset(&preview.reviewed) {
                return Err(invalid(STALE));
            }
            if hidden.len() == preview.reviewed.len() {
                return Err(invalid("Keep at least one model visible."));
            }
            // An account switch or a partial response can hide models from
            // this particular preview. Preserve those IDs for the next one.
            definition
                .hidden
                .retain(|id| !preview.reviewed.contains(id));
            definition.hidden.extend(hidden);
        }
        edit.pool.custom = Some(definition);
        edit.pool.changed();
        let preview_id = preview.id.clone();
        let replace = preview.replace;
        edit.commit_as(&id)?;
        *guard = None;
        self.catalog
            .lock()
            .unwrap()
            .retain(|(provider, _, _), _| provider != &id && provider != &preview_id);
        let mut notice = None;
        if replace {
            let had = self.overrides().contains_key(&preview_id);
            if overrides::forget(&self.home, &preview_id).is_err() {
                notice = Some("Provider saved. The old model settings could not be removed.");
            } else if had && changes.is_empty() {
                notice = Some("Provider saved. The old model settings were removed.");
            }
        }
        if overrides::set(&self.home, &id, &changes).is_err() {
            notice = Some(
                "Provider saved. The model settings could not be saved. Set them in model details.",
            );
        }
        let mut info = self.account_info();
        info["saved_provider"] = json!(id);
        if let Some(notice) = notice {
            info["notice"] = json!(notice);
        }
        if info["notice"].is_null() {
            info["notice"] = json!("Provider saved. Choose a model or add another key.");
        }
        Ok(info)
    }

    pub(in crate::daemon) fn remove_custom(&self, p: &Value, id: &str) -> io::Result<Value> {
        if !is_id(id) {
            return Err(invalid(MISSING));
        }
        let mut edit = self.accounts.edit(id)?;
        version(p, &edit.pool)?;
        edit.pool = Pool::default();
        edit.commit()?;
        self.catalog
            .lock()
            .unwrap()
            .retain(|(provider, _, _), _| provider != id);
        let mut info = self.account_info();
        if overrides::forget(&self.home, id).is_ok() {
            info["overrides"] = overrides::public(&self.overrides());
        } else {
            info["notice"] = json!("Provider removed. The model settings could not be removed.");
        }
        info["removed_provider"] = json!(id);
        Ok(info)
    }
}

#[cfg(test)]
mod tests;

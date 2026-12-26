//! Conversations select a provider and model. The paired launcher's settings
//! supply that provider's active credentials when each turn starts.
use super::*;
use crate::{presets, vault};
use std::path::PathBuf;
mod custom;
mod library;
mod profiles;
use profiles::{Accounts, Credential, Pool};

use crate::provider_routes::resolve_first_party_route_os;
use crate::sign_in::{self, Account};
use kepik_core::provider::ProviderProtocol;
use kepik_core::tools::runtime::ReferenceFolder;
use std::collections::BTreeMap;
use std::time::Instant;

const MAX_CACHED_CATALOGS: usize = 32;

type CatalogKey = (String, Option<uuid::Uuid>, uuid::Uuid);
type CatalogCache = BTreeMap<CatalogKey, Catalog>;

#[derive(Default)]
pub(super) struct Settings {
    home: PathBuf,
    accounts: Arc<Accounts>,
    pub(super) mobile_providers: bool,
    pub control: Option<String>,
    // None inherits the launch configuration. Without a configured limit
    // the daemon uses Auto (wire value zero) for parent turns.
    steps: Mutex<Option<u32>>,
    catalog: Mutex<CatalogCache>,
    preview: Mutex<Option<custom::Preview>>,
    pub(super) reference: Mutex<Option<Arc<ReferenceFolder>>>,
    pub(super) serial: tokio::sync::Mutex<()>,
    library: Arc<Mutex<library::Cache>>,
}
#[derive(Clone)]
struct Catalog {
    provider: String,
    active: Option<uuid::Uuid>,
    revision: uuid::Uuid,
    models: Vec<Value>,
    detail_endpoint_unsupported: bool,
    created: Instant,
}

fn name(id: &str) -> &'static str {
    match id {
        "chatgpt" => "Using ChatGPT plan",
        "openai" => "OpenAI API",
        "anthropic" => "Anthropic API",
        "google" => "Gemini API (text)",
        "zai" => "Z.ai Coding Plan",
        "openrouter" => "OpenRouter credits",
        "compatible" => "Compatible API",
        _ => presets::find(id).map_or("Default", |p| p.label),
    }
}
fn direct(
    provider: &str,
    saved: Option<String>,
) -> io::Result<crate::provider_routes::FirstPartyRoute> {
    resolve_first_party_route_os(&|key| match key {
        "KEPIK_PROVIDER" => Some(provider.into()),
        "KEPIK_MODEL" | "KEPIK_PROVIDER_ACCOUNT" => None,
        // The account picker always selects first-party origins.
        k if k.ends_with("_BASE_URL") => None,
        k if Some(k) == presets::key_name(provider) && saved.is_some() => {
            saved.clone().map(Into::into)
        }
        _ => std::env::var_os(key),
    })
    .ok()
    .flatten()
    .ok_or_else(|| {
        invalid(match provider {
            "openai" => "Set OPENAI_API_KEY before launching Kepik.",
            "google" => "Set GEMINI_API_KEY before launching Kepik.",
            "anthropic" => "Set ANTHROPIC_API_KEY before launching Kepik.",
            _ => "Unsupported connection.",
        })
    })
}
fn selected_steps(request: &Value, configured: Option<u32>) -> io::Result<u32> {
    match (request.get("mode"), request.get("steps")) {
        (Some(mode), None) if mode == "adaptive" => {
            if configured.is_some() {
                return Err(invalid(
                    "Auto steps are unavailable while KEPIK_MAX_STEPS is set.",
                ));
            }
            Ok(0)
        }
        (None, Some(value)) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("Choose a positive step limit.")),
        _ => Err(invalid("Choose Auto or a positive step limit.")),
    }
}

pub(super) fn parse_mobile_providers_flag(raw: Option<&str>) -> bool {
    raw.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

pub(super) fn mobile_providers_from_env(control: Option<&str>) -> bool {
    if control.is_some_and(|c| !c.is_empty()) {
        return false;
    }
    parse_mobile_providers_flag(std::env::var("KEPIK_MOBILE_PROVIDERS").ok().as_deref())
}

impl Settings {
    pub fn new(home: &Path, control: Option<String>) -> Self {
        let mobile = !cfg!(test)
            && parse_mobile_providers_flag(std::env::var("KEPIK_MOBILE_PROVIDERS").ok().as_deref());
        Self::with_mobile_providers(home, control, mobile)
    }

    pub(super) fn with_mobile_providers(
        home: &Path,
        control: Option<String>,
        mobile: bool,
    ) -> Self {
        let control = control.filter(|c| !c.is_empty());
        let mobile_providers = mobile && control.is_none();
        let accounts = if control.is_some() || mobile_providers {
            Accounts::new(home)
        } else {
            Arc::default()
        };
        Self {
            home: home.into(),
            accounts,
            mobile_providers,
            control,
            ..Self::default()
        }
    }

    fn key_for(id: &str, pool: Option<&Pool>) -> Option<String> {
        let key = if let Some(pool) = pool.filter(|p| !p.accounts.is_empty()) {
            pool.current()?.key()?.to_string()
        } else {
            std::env::var(presets::key_name(id)?).ok().or_else(|| {
                (id == "google")
                    .then(|| std::env::var("GOOGLE_API_KEY").ok())
                    .flatten()
            })?
        };
        (!key.trim().is_empty() && presets::key_allowed(id, &key).is_ok()).then_some(key)
    }

    #[cfg(test)]
    fn saved(&self, id: &str) -> Option<String> {
        self.accounts
            .pool(id)
            .ok()?
            .current()?
            .key()
            .map(str::to_owned)
    }

    #[cfg(test)]
    pub(super) fn fixture_key(&self, id: &str, key: &str) {
        self.accounts.fixture(id, Some(Credential::Key(key.into())));
    }

    #[cfg(test)]
    fn remember(&self, slot: &str, value: &impl serde::Serialize) {
        vault::save(&self.home, slot, value).unwrap();
    }
    fn store_catalog(&self, entry: Catalog) {
        let key = (entry.provider.clone(), entry.active, entry.revision);
        let mut guard = self.catalog.lock().unwrap();
        if guard.len() >= MAX_CACHED_CATALOGS && !guard.contains_key(&key) {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, cached)| cached.created)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(key, entry);
    }

    fn cached_catalog_hint(
        &self,
        id: &str,
        pool: &Pool,
        read: custom::CatalogRead,
    ) -> (Vec<Value>, bool) {
        if read == custom::CatalogRead::Reload {
            return (Vec::new(), false);
        }
        let guard = self.catalog.lock().unwrap();
        guard
            .get(&(id.to_owned(), pool.active, pool.revision))
            .map(|c| (c.models.clone(), c.detail_endpoint_unsupported))
            .unwrap_or_default()
    }

    pub(super) fn cached_context_window(&self, provider_id: &str, model: &str) -> Option<u64> {
        let pool = self.accounts.pool(provider_id).ok();
        let guard = self.catalog.lock().unwrap();
        let catalog = pool
            .as_ref()
            .and_then(|pool| guard.get(&(provider_id.to_owned(), pool.active, pool.revision)))
            .or_else(|| {
                guard
                    .iter()
                    .filter(|((p, _, _), _)| p == provider_id)
                    .max_by_key(|(_, c)| c.created)
                    .map(|(_, c)| c)
            })?;

        let window_of = |entry: &Value| {
            entry["context_length"]
                .as_u64()
                .or_else(|| entry["max_input_tokens"].as_u64())
                .filter(|w| *w > 0)
        };

        if let Some(entry) = catalog
            .models
            .iter()
            .find(|entry| entry["id"].as_str() == Some(model))
        {
            return window_of(entry);
        }

        let provider_prefix = format!("{provider_id}/");
        fn strip_known_prefix<'a>(id: &'a str, provider_prefix: &str) -> Option<&'a str> {
            id.strip_prefix("models/")
                .or_else(|| id.strip_prefix(provider_prefix))
        }
        let model_no_known = strip_known_prefix(model, &provider_prefix);
        if let Some(entry) = catalog.models.iter().find(|entry| {
            let Some(entry_id) = entry["id"].as_str() else {
                return false;
            };
            model_no_known.is_some_and(|m| m == entry_id)
                || strip_known_prefix(entry_id, &provider_prefix).is_some_and(|e| e == model)
                || model_no_known
                    .zip(strip_known_prefix(entry_id, &provider_prefix))
                    .is_some_and(|(m, e)| m == e)
        }) {
            return window_of(entry);
        }

        fn strip_first_segment(id: &str) -> Option<&str> {
            id.split_once('/').map(|(_, rest)| rest)
        }
        let model_tail = strip_first_segment(model);
        let mut matches = catalog.models.iter().filter(|entry| {
            let Some(entry_id) = entry["id"].as_str() else {
                return false;
            };
            model_tail.is_some_and(|m| m == entry_id)
                || strip_first_segment(entry_id).is_some_and(|e| e == model)
                || model_tail
                    .zip(strip_first_segment(entry_id))
                    .is_some_and(|(m, e)| m == e)
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        window_of(first)
    }

    pub(super) fn permission_settings(&self) -> permissions::PersistedPermissionSettings {
        permissions::load_permission_settings(&self.home)
    }

    pub(super) fn explicit_permission_mode(&self) -> Option<permissions::PermissionMode> {
        permissions::load_explicit_permission_mode(&self.home)
    }

    pub(super) fn set_permission_settings(
        &self,
        updated: permissions::PersistedPermissionSettings,
    ) -> io::Result<permissions::PersistedPermissionSettings> {
        permissions::save_permission_settings(&self.home, updated)
    }

    pub fn steps(&self) -> u32 {
        self.steps.lock().unwrap().unwrap_or_else(|| {
            kepik_core::budget::TurnBudget::from_env()
                .max_steps
                .unwrap_or_default()
        })
    }
    pub fn label(&self, meta: &Map<String, Value>) -> String {
        self.route_name(
            meta.get("connection")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )
    }
    pub(super) fn account_info(&self) -> Value {
        let mut info = json!({"connected":false,"steps":self.steps()});
        info["reference"] = json!(self
            .reference
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| { json!({"path": r.path(), "name": r.name()}) }));
        let (pools, unavailable) = self.accounts.snapshot();
        info["custom_providers"] = json!(true);
        let mut providers: Vec<_> = pools
            .iter()
            .filter_map(|(id, pool)| Some(pool.custom.as_ref()?.describe(id, pool.revision)))
            .collect();
        providers.sort_by_key(|row| row["label"].as_str().unwrap_or_default().to_lowercase());
        providers.extend(presets::PRESETS.iter().map(presets::Preset::describe));
        info["presets"] = Value::Array(providers);
        info["profiles"] = Value::Object(
            pools
                .iter()
                .map(|(provider, pool)| (provider.clone(), pool.public()))
                .collect(),
        );
        info["keys"] = json!(presets::PRESETS
            .iter()
            .map(|p| p.id)
            .chain(["openai", "google", "anthropic"])
            .filter(|id| Self::key_for(id, pools.get(*id)).is_some())
            .collect::<Vec<_>>());
        info["saved"] = json!(pools
            .keys()
            .filter(|id| !matches!(id.as_str(), "chatgpt" | "openrouter"))
            .collect::<Vec<_>>());
        info["registration"] =
            json!(pools.contains_key("chatgpt") || sign_in::has_registration(&self.home));
        info["router_saved"] = json!(pools.contains_key("openrouter"));
        if unavailable {
            info["notice"] =
                json!("Vault unavailable. Check saved accounts. New access may be temporary.");
        }
        info["router"] = json!(pools.get("openrouter").and_then(Pool::current).is_some());
        if let Some(p) = pools.get("chatgpt").and_then(Pool::current) {
            if let Some(account) = p.account().filter(|a| a.valid()) {
                info["connected"] = json!(true);
                info["account"] = json!(account.label);
            }
        }
        info
    }

    pub(super) async fn account_action(
        &self,
        request: &Value,
        id: &str,
        action: &str,
    ) -> io::Result<Value> {
        let custom = custom::is_id(id);
        if !custom
            && id != "chatgpt"
            && id != "openrouter"
            && presets::key_name(id).is_none()
            && id != "zai"
        {
            return Err(invalid("Unknown provider."));
        }
        if id == "zai" && !matches!(action, "remove_account" | "forget_key") {
            return Err(invalid(presets::RETIRED_ZAI));
        }
        let target = request
            .get("account_id")
            .map(|v| {
                v.as_str()
                    .and_then(|s| uuid::Uuid::parse_str(s).ok())
                    .ok_or_else(|| invalid("Select a saved account."))
            })
            .transpose()?;
        let required = || target.ok_or_else(|| invalid("Select a saved account."));
        let notice = match action {
            "add_account" => {
                self.accounts.add_account(id, target, false).await?;
                "Account connected and active."
            }
            "sign_out" if id == "chatgpt" => self.accounts.sign_out(Some(required()?)).await?,
            "logout" if id == "chatgpt" => self.accounts.sign_out(None).await?,
            _ => {
                let mut edit = self.accounts.edit(id)?;
                let pool = &mut edit.pool;
                if custom {
                    custom::definition(pool)?;
                }
                let notice = match action {
                    "save_key"
                        if (custom || id == "openrouter" || presets::key_name(id).is_some())
                            && target.is_none() =>
                    {
                        let key = custom::key(request)?;
                        presets::key_allowed(id, key).map_err(invalid)?;
                        pool.add(Credential::Key(key.into()), None)?;
                        if let Some(definition) = &mut pool.custom {
                            definition.anonymous = false;
                        }
                        "Key encrypted for your Windows account. Select Models to continue."
                    }
                    "select_account" => {
                        let item = pool.get(required()?)?;
                        if let Some(key) = item.key() {
                            presets::key_allowed(id, key).map_err(invalid)?;
                        }
                        pool.select(required()?)?;
                        "Account selected."
                    }
                    "auto_switch" => {
                        let enabled = request["enabled"]
                            .as_bool()
                            .ok_or_else(|| invalid("Choose on or off."))?;
                        pool.enable(enabled)?;
                        if enabled {
                            "Automatic switching enabled for this provider."
                        } else {
                            "Automatic switching disabled."
                        }
                    }
                    "remove_account" | "forget_key" | "forget_router" => {
                        let item = match action {
                            "remove_account" => required()?,
                            "forget_key"
                                if presets::key_name(id).is_some()
                                    || id == "zai"
                                    || id == "openrouter"
                                    || custom =>
                            {
                                pool.active.ok_or_else(|| invalid("Select a saved key."))?
                            }
                            "forget_router" if id == "openrouter" => pool
                                .active
                                .ok_or_else(|| invalid("Select an OpenRouter account."))?,
                            _ => return Err(invalid("Invalid account action.")),
                        };
                        let registration = pool.get(item)?.account().cloned();
                        pool.disconnect(item, true)?;
                        if let Some(account) = registration {
                            sign_in::forget_registration(&self.home, &account)?;
                        }
                        match id {
                            "openrouter" => "Disconnected locally. Revoke the key at openrouter.ai/settings/keys.",
                            "chatgpt" => "Saved registration removed.",
                            _ => "Saved key removed. Environment keys are unchanged.",
                        }
                    }
                    _ => return Err(invalid("Invalid account action.")),
                };
                edit.commit()?;
                notice
            }
        };
        self.catalog.lock().unwrap().retain(|(p, _, _), _| p != id);
        let mut info = self.account_info();
        if let Some(warning) = info["notice"].as_str() {
            if matches!(
                action,
                "sign_out" | "logout" | "remove_account" | "forget_router" | "forget_key"
            ) {
                info["notice"] = json!(format!("{notice}\n{warning}"));
            }
        } else {
            info["notice"] = json!(notice);
        }
        Ok(info)
    }
}
impl Daemon {
    pub(super) async fn await_active_login(&self, session_id: &str) -> io::Result<()> {
        if self.settings.accounts.renewal_pending()
            && self
                .open_client_journal(session_id)?
                .meta()
                .get("connection")
                .and_then(Value::as_str)
                == Some("chatgpt")
        {
            self.settings.accounts.await_renewal().await?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn router_client(&self) -> io::Result<ProviderClient> {
        Self::router_for(&self.settings.accounts.pool("openrouter")?)
    }
    fn router_for(pool: &Pool) -> io::Result<ProviderClient> {
        let key = pool
            .current()
            .and_then(profiles::Profile::key)
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| invalid("Choose an OpenRouter account in Accounts & models."))?;
        ProviderClient::with_direct_protocol(
            "https://openrouter.ai/api",
            key,
            ProviderProtocol::OpenAi,
        )
        .map_err(|_| invalid("OpenRouter connection unavailable."))
    }

    fn provider_pool(&self, id: &str) -> io::Result<Pool> {
        if id == "compatible" {
            return Ok(Pool::default());
        }
        let pool = self.settings.accounts.pool(id)?;
        if custom::is_id(id) {
            custom::definition(&pool)?;
        }
        if !pool.accounts.is_empty() && pool.active.is_none() {
            return Err(invalid("Select an account in Accounts & models first."));
        }
        if pool.current().is_some_and(|p| p.exhausted) {
            return Err(invalid(
                "This account is paused. Select an account in Accounts & models to resume.",
            ));
        }
        Ok(pool)
    }

    fn compatible_client(&self, id: &str) -> io::Result<ProviderClient> {
        self.compatible_for(id, &self.provider_pool(id)?)
    }

    fn compatible_for(&self, id: &str, pool: &Pool) -> io::Result<ProviderClient> {
        if custom::is_id(id) {
            return custom::definition(pool)?.client(pool);
        }
        let (base, key) = if id == "zai" {
            return Err(invalid(presets::RETIRED_ZAI));
        } else if let Some(preset) = presets::find(id) {
            let key = Settings::key_for(id, Some(pool))
                .ok_or_else(|| invalid("Enter a key for this provider."))?;
            (preset.origin.to_owned(), key)
        } else if id == "compatible" {
            if self.config.first_party_route().is_some() {
                return Err(invalid(
                    "Unset KEPIK_PROVIDER before selecting a compatible endpoint.",
                ));
            }
            let endpoint = self.model_catalog.resolve_endpoint(&self.config);
            (endpoint.base_url, endpoint.api_key)
        } else {
            return Err(invalid("Unknown provider."));
        };
        ProviderClient::with_direct_protocol(base, key, ProviderProtocol::OpenAi)
            .map_err(|_| invalid("Check KEPIK_BASE_URL and the compatible endpoint configuration."))
    }

    async fn connect_models(
        &self,
        id: &str,
        pool: &Pool,
        read: custom::CatalogRead,
    ) -> io::Result<kepik_core::provider::DiscoveredModels> {
        let unavailable =
            |_| invalid("Cannot load this provider's models. Check access and connectivity.");
        let (previous, detail_unsupported) = self.settings.cached_catalog_hint(id, pool, read);
        let discover = |client: ProviderClient| async move {
            client
                .discover_chat_models_cached(
                    kepik_core::provider::CatalogSource::Standard,
                    &previous,
                    detail_unsupported,
                )
                .await
                .map_err(unavailable)
        };
        match id {
            id if custom::is_id(id) => self.settings.custom_catalog(id, pool, read).await,
            "chatgpt" => {
                let access = pool
                    .current()
                    .and_then(profiles::Profile::account)
                    .filter(|a| a.valid())
                    .ok_or_else(|| invalid("Sign in to ChatGPT in Accounts & models."))?;
                let models = sign_in::models(&access.access).await?;
                Ok(kepik_core::provider::DiscoveredModels {
                    models,
                    ..Default::default()
                })
            }
            "openrouter" => {
                let client = Self::router_for(pool)?;
                discover(client).await
            }
            "zai" => Err(invalid(presets::RETIRED_ZAI)),
            _ if id == "compatible" || presets::find(id).is_some() => {
                let client = self.compatible_for(id, pool)?;
                if let Some(plan) = presets::plan(id).filter(|p| !p.models.is_empty()) {
                    return Ok(kepik_core::provider::DiscoveredModels {
                        models: plan
                            .models
                            .iter()
                            .map(|model| json!({"id":model}))
                            .collect(),
                        ..Default::default()
                    });
                }
                if id == "zai-api" {
                    return Ok(kepik_core::provider::DiscoveredModels {
                        models: vec![json!({"id":"glm-5.4"})],
                        ..Default::default()
                    });
                }
                // Go publishes a public catalog outside the inference protocol path.
                // Keep the credential out of this request.
                let catalog = if id == "go" {
                    ProviderClient::with_direct_protocol(
                        "https://opencode.ai/inference/go",
                        "",
                        ProviderProtocol::OpenAi,
                    )
                    .map_err(unavailable)?
                } else {
                    client
                };
                discover(catalog).await
            }
            "openai" | "anthropic" | "google" => {
                let client = direct(
                    id,
                    pool.current()
                        .and_then(profiles::Profile::key)
                        .map(str::to_owned),
                )?
                .build_client()
                .map_err(unavailable)?;
                let list = client.list_native_models().await.map_err(unavailable)?;
                Ok(kepik_core::provider::DiscoveredModels {
                    models: list.into_iter().map(custom::native_model).collect(),
                    ..Default::default()
                })
            }
            _ => Err(invalid("Unknown provider.")),
        }
    }

    pub(super) fn with_default_provider(&self, mut info: Value) -> Value {
        let endpoint = self.model_catalog.resolve_endpoint(&self.config);
        info["default_model"] = json!(self.configured_default_model());
        info["default_available"] = json!(!endpoint.base_url.is_empty());
        // Never forward the configured endpoint or credential in a status snapshot.
        info["can_import"] = json!(
            self.config.first_party_route().is_none()
                && custom::template(&endpoint.base_url, &endpoint.api_key).is_ok()
        );
        info
    }

    pub(super) async fn settings_request(&self, p: &Value) -> io::Result<Value> {
        let control = self.settings.control.as_deref().filter(|c| !c.is_empty());
        if control.is_none() || control != p["control"].as_str() {
            return Err(invalid("Use kepik launch to manage accounts and limits."));
        }
        if p["op"] == "library" {
            return self.library(p).await;
        }
        if p["op"] == "project_scope" {
            // Only the paired launcher can inspect the opened project path.
            // The public capabilities RPC keeps its staged-workspace contract.
            let files = self.selected_project(p)?;
            return Ok(json!({"effects_workspace": files.workspace_root()}));
        }
        if self.config.folderless && (p.get("cwd") != Some(&Value::Null) || p["op"] == "reference")
        {
            return Err(invalid("No folder is attached to this chat."));
        }
        // Only the paired client can request prompt previews, scoped to its folder.
        // Never put prompt text in the shared session registry or journal metadata.
        if p["op"] == "history" {
            let cwd = if self.config.folderless {
                ""
            } else {
                p["cwd"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("No workspace."))?
            };
            let mut recent = Vec::new();
            for mut session in self
                .sessions()
                .into_iter()
                .filter(|s| session_cwd_matches(&s.cwd, cwd))
            {
                let Ok(events) = self
                    .open_client_journal(&session.session_id)
                    .and_then(|j| j.read_all())
                else {
                    continue;
                };
                let Some(prompt) = events
                    .iter()
                    .find(|e| e.kind() == Some("user"))
                    .and_then(|e| e.get("text"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                if session.title.is_empty() || session.title == session.session_id {
                    session.title = prompt
                        .trim()
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(96)
                        .collect();
                }
                let ts = events
                    .last()
                    .and_then(|e| e.get("ts"))
                    .and_then(Value::as_f64)
                    .unwrap_or_default();
                let branched = events.iter().any(|e| {
                    e.kind() == Some("meta") && e.get("parent").is_some_and(Value::is_string)
                });
                let mut entry = json!(session);
                entry["folderless"] = json!(self.config.folderless);
                if branched {
                    entry["branched"] = json!(true);
                }
                if events.iter().any(|e| {
                    subagent_thread::child_id(e).is_some_and(|id| id != session.session_id)
                }) {
                    entry["has_subagents"] = json!(true);
                }
                recent.push((ts, entry));
            }
            recent.sort_by(|a, b| b.0.total_cmp(&a.0));
            return Ok(json!({"sessions":recent.into_iter().map(|(_,s)|s).collect::<Vec<_>>()}));
        }
        let _guard = self
            .settings
            .serial
            .try_lock()
            .map_err(|_| invalid("A connection request is still in progress."))?;
        let id = p["provider"].as_str().unwrap_or_default();
        match p["op"].as_str() {
            Some("preview_provider") => self.settings.preview_custom(p, id).await,
            Some("save_provider") => self.settings.save_custom(p),
            Some("remove_provider") => self.settings.remove_custom(p, id),
            Some("continue_in_project") => self.continue_in_project(p),
            Some("save_key" | "connect" | "start" | "switch_model") if id == "zai" => {
                Err(invalid(presets::RETIRED_ZAI))
            }
            Some(
                op @ ("save_key" | "forget_key" | "add_account" | "select_account" | "sign_out"
                | "remove_account" | "auto_switch"),
            ) => self.settings.account_action(p, id, op).await,
            Some("status") => Ok(self.with_default_provider(self.settings.account_info())),
            Some("compatible_template") if self.config.first_party_route().is_none() => {
                let endpoint = self.model_catalog.resolve_endpoint(&self.config);
                let url = custom::template(&endpoint.base_url, &endpoint.api_key)?;
                Ok(json!({"base_url":url}))
            }
            Some("reference") => {
                let folder = match p.get("path") {
                    Some(Value::Null) => None,
                    Some(Value::String(path)) => {
                        let cwd = p["cwd"].as_str().ok_or_else(|| invalid("No workspace."))?;
                        let files = self
                            .config
                            .reference_files(Path::new(cwd), Path::new(path))?;
                        Some(Arc::new(ReferenceFolder::new(files)))
                    }
                    _ => return Err(invalid("Select a reference folder.")),
                };
                *self.settings.reference.lock().unwrap() = folder;
                Ok(self.settings.account_info())
            }
            Some("steps") => {
                let steps =
                    selected_steps(p, kepik_core::budget::TurnBudget::from_env().max_steps)?;
                *self.settings.steps.lock().unwrap() = Some(steps);
                let mut info = self.settings.account_info();
                info["notice"] = json!("Saved for new turns until the daemon stops.");
                Ok(info)
            }
            Some("connect") if id == "usage" => {
                sign_in::browser(kepik_types::CHATGPT_USAGE_URL)?;
                Ok(self.settings.account_info())
            }
            Some("connect") if id == "forget_router" => {
                self.settings
                    .account_action(p, "openrouter", "forget_router")
                    .await
            }
            Some("connect") if id == "logout" => {
                self.settings.account_action(p, "chatgpt", "logout").await
            }
            Some("connect") => self.connect_provider_models(p, id, true).await,
            Some("repeat") => {
                if self.config.deepthink_controller_enabled() {
                    return Err(invalid("Provider sessions require the standard chat loop."));
                }
                let previous = p["session_id"]
                    .as_str()
                    .ok_or_else(|| invalid("Select a conversation."))?;
                let prior = self.open_client_journal(previous)?.meta();
                let previous_cwd = if self.config.folderless {
                    None
                } else {
                    let cwd = p["cwd"].as_str().ok_or_else(|| invalid("No workspace."))?;
                    self.config.project_files_for(Path::new(cwd))?;
                    let previous = prior
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|s| session_cwd_matches(s, cwd))
                        .ok_or_else(|| invalid("Select a conversation in this folder."))?;
                    Some(Path::new(previous))
                };
                let model = require_real_model(prior.get("model").and_then(Value::as_str))?;
                let id = prior
                    .get("connection")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("Select a connection in Settings."))?;
                if id == "chatgpt" {
                    self.settings.accounts.await_renewal().await?;
                }
                self.selected_client(previous, &prior, model)?;
                self.start_paired_session(previous_cwd, model, id)
            }
            Some(op @ ("start" | "switch_model")) => {
                if self.config.deepthink_controller_enabled() {
                    return Err(invalid("Provider sessions require the standard chat loop."));
                }
                let model = p["model"]
                    .as_str()
                    .ok_or_else(|| invalid("Choose a model."))?;
                let switching = op == "switch_model";
                if switching && !p["provider"].is_string() {
                    return Err(invalid("Choose a connection."));
                }
                if switching && id.is_empty() {
                    if self
                        .model_catalog
                        .resolve_endpoint(&self.config)
                        .base_url
                        .is_empty()
                    {
                        return Err(invalid("Default connection unavailable."));
                    }
                } else if !self.has_cached_catalog_model(id, model)? {
                    return Err(invalid("Select the provider again to refresh its models."));
                }
                let path = if self.config.folderless {
                    None
                } else {
                    let cwd = p["cwd"].as_str().ok_or_else(|| invalid("No workspace."))?;
                    let path = Path::new(cwd);
                    let files = self.config.project_files_for(path)?;
                    let path = files.map_or(path, FsTool::workspace_root);
                    if !path.is_dir() {
                        return Err(invalid("Workspace unavailable."));
                    }
                    Some(path)
                };
                require_real_model(Some(model))?;
                if switching {
                    let sid = session_id_from(p, "switch_model")?;
                    let journal = self.open_client_journal(sid)?;
                    let meta = journal.meta();
                    if subagent_thread::is_child(sid, &meta)
                        || path.is_some_and(|root| {
                            !meta.get("cwd").and_then(Value::as_str).is_some_and(|cwd| {
                                session_cwd_matches(cwd, &root.to_string_lossy())
                            })
                        })
                        || (path.is_none() && p.get("cwd") != Some(&Value::Null))
                    {
                        return Err(invalid("Select a conversation in this folder."));
                    }
                    return self.switch_provider_model(sid, meta, id, model).await;
                }
                self.start_paired_session(path, model, id)
            }
            _ => Err(invalid("Unknown settings action.")),
        }
    }

    pub(super) async fn switch_provider_model(
        &self,
        sid: &str,
        mut meta: Map<String, Value>,
        id: &str,
        model: &str,
    ) -> io::Result<Value> {
        if id.is_empty() {
            meta.remove("connection");
        } else {
            meta.insert("connection".into(), json!(id));
        }
        if id == "chatgpt" && self.settings.accounts.renewal_pending() {
            self.settings.accounts.await_renewal().await?;
        }
        self.selected_client(sid, &meta, model)?;
        let mut result = self
            .send_model_choice(sid, model.into(), Some(id.into()))
            .await?;
        result["provider"] = json!(id);
        result["connection_name"] = json!(self.settings.route_name(id));
        if custom::is_id(id) {
            result["custom_provider_id"] = json!(id);
        }
        Ok(result)
    }

    pub(super) fn has_cached_catalog_model(&self, id: &str, model: &str) -> io::Result<bool> {
        let pool = self.provider_pool(id)?;
        let catalog_guard = self.settings.catalog.lock().unwrap();
        let entry = catalog_guard
            .get(&(id.to_owned(), pool.active, pool.revision))
            .or_else(|| {
                (!custom::is_id(id))
                    .then(|| {
                        catalog_guard
                            .iter()
                            .filter(|((p, active, _), _)| p == id && *active == pool.active)
                            .max_by_key(|(_, c)| c.created)
                            .map(|(_, c)| c)
                    })
                    .flatten()
            });
        Ok(entry.is_some_and(|c| {
            c.created.elapsed() < std::time::Duration::from_secs(300)
                && c.models
                    .iter()
                    .any(|entry| entry["id"] == model && entry["chat"] != false)
        }))
    }

    pub(super) async fn connect_provider_models(
        &self,
        p: &Value,
        id: &str,
        allow_browser_login: bool,
    ) -> io::Result<Value> {
        if id == "chatgpt" {
            let pool = self.provider_pool(id)?;
            if !allow_browser_login && pool.accounts.is_empty() {
                return Err(invalid(
                    "Connect ChatGPT on Kepik Desktop first, then reopen this provider.",
                ));
            }
            self.settings.accounts.prepare_chatgpt_catalog().await?;
        } else if id == "openrouter"
            && allow_browser_login
            && self.provider_pool(id)?.accounts.is_empty()
        {
            self.settings.accounts.add_account(id, None, false).await?;
        }
        let pool = self.provider_pool(id)?;
        let discovered = if let Some(model) = p["model"]
            .as_str()
            .filter(|_| presets::find(id).is_some() || id == "compatible" || custom::is_id(id))
        {
            require_real_model(Some(model))?;
            if !kepik_core::provider::is_valid_catalog_model_id(model) {
                return Err(invalid("Check the model ID."));
            }
            self.compatible_client(id)?;
            kepik_core::provider::DiscoveredModels {
                models: vec![json!({"id":model})],
                ..Default::default()
            }
        } else {
            let read = if p["refresh"] != true {
                custom::CatalogRead::Open
            } else if p["manual_reload"] == true {
                custom::CatalogRead::Reload
            } else {
                custom::CatalogRead::Automatic
            };
            self.connect_models(id, &pool, read).await?
        };
        let current = self.provider_pool(id)?;
        if current.active != pool.active || current.revision != pool.revision {
            return Err(invalid("Account changed. Load models again."));
        }
        if discovered.models.is_empty() {
            return Err(invalid("No models available for this account."));
        }
        let mut info = self.settings.account_info();
        info["partial"] = json!(discovered.partial);
        info["models"] = custom::public_models(&discovered.models);
        if info["notice"].is_null() {
            info["notice"] = if let Some(plan) = presets::plan(id) {
                json!(format!("{} Access depends on your plan.", plan.billing))
            } else {
                json!(format!(
                    "{}   Select a model to start a fresh session.",
                    self.settings.route_name(id)
                ))
            };
        }
        self.settings.store_catalog(Catalog {
            provider: id.into(),
            active: pool.active,
            revision: pool.revision,
            models: discovered.models,
            detail_endpoint_unsupported: discovered.detail_endpoint_unsupported,
            created: Instant::now(),
        });
        Ok(info)
    }

    fn selected_project(&self, p: &Value) -> io::Result<&FsTool> {
        let cwd = p["cwd"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| invalid("Choose a project folder."))?;
        let files = self
            .config
            .project_files_for(cwd)?
            .ok_or_else(|| invalid("Choose a project folder."))?;
        if files.workspace_root().as_os_str() != cwd.as_os_str() {
            return Err(invalid("The selected folder changed. Choose it again."));
        }
        Ok(files)
    }

    fn continue_in_project(&self, p: &Value) -> io::Result<Value> {
        let files = self.selected_project(p)?;
        let id = p["session_id"]
            .as_str()
            .ok_or_else(|| invalid("Choose a conversation."))?;
        // This is the only cross-scope open for continuing a chat. Never
        // retarget the original journal or trust a client-supplied root.
        let mut source = Journal::open_existing(&self.config.kepik_home, id)?;
        let _lease = source.try_acquire_turn_lease()?;
        source.refresh()?;
        let meta = source.meta();
        if !source.is_folderless()? || subagent_thread::is_child(id, &meta) {
            return Err(invalid("Select a conversation without a project."));
        }
        let model = require_real_model(meta.get("model").and_then(Value::as_str))?;
        if source.turn_is_open()
            || source.pending_restore_intent()?.is_some()
            || !source.warnings().is_empty()
            || recover_events(source.events())?.requires_operator_review()
        {
            return Err(invalid("Finish or review the current turn first."));
        }
        // Validate the same provider and model with its active profile before
        // publishing the continuation. This does not send a provider request.
        self.selected_client(id, &meta, model)?;
        let sid = format!("s_{}", uuid::Uuid::new_v4().simple());
        let child = source.continue_in_project(&sid, files)?;
        let summary = summary_from_journal(&sid, &child, &child.meta());
        self.sessions.write().unwrap().insert(sid.clone(), summary);
        Ok(json!({"session_id":sid,"source_session_id":id}))
    }

    fn start_paired_session(
        &self,
        cwd: Option<&Path>,
        model: &str,
        connection: &str,
    ) -> io::Result<Value> {
        if self.config.folderless != cwd.is_none() {
            return Err(invalid("The conversation scope changed."));
        }
        let mut meta = json!({
            "cwd":cwd, "parent":null, "model":model, "connection":connection
        });
        if self.config.folderless {
            meta["folderless"] = json!(true);
        }
        let sid = format!("s_{}", uuid::Uuid::new_v4().simple());
        std::fs::create_dir(self.config.kepik_home.join("sessions").join(&sid))?;
        let mut journal = Journal::new(&self.config.kepik_home, &sid)?;
        journal.emit("meta", meta)?;
        let summary = summary_from_journal(&sid, &journal, &journal.meta());
        self.sessions.write().unwrap().insert(sid.clone(), summary);
        Ok(json!({"session_id":sid}))
    }

    pub(super) fn selected_client(
        &self,
        sid: &str,
        meta: &Map<String, Value>,
        model: &str,
    ) -> io::Result<Option<ProviderClient>> {
        let error = |_| invalid("Provider configuration is invalid.");
        let connection = meta.get("connection").and_then(Value::as_str);
        let pool = connection
            .map(|id| self.provider_pool(id))
            .transpose()?
            .unwrap_or_default();
        let (client, responses) = match meta.get("connection") {
            None => {
                let Some(route) = self.config.first_party_route() else {
                    return Ok(None);
                };
                route.admit_model(model)?;
                (
                    route.build_client().map_err(error)?,
                    route.protocol() == ProviderProtocol::OpenAiResponses,
                )
            }
            Some(value) => match value
                .as_str()
                .ok_or_else(|| invalid("Invalid connection."))?
            {
                "chatgpt" => {
                    let a = pool
                        .current()
                        .and_then(profiles::Profile::account)
                        .filter(|a| a.connected())
                        .ok_or_else(|| invalid("Sign in to ChatGPT in Accounts & models."))?;
                    if !a.valid() {
                        return Err(invalid("ChatGPT is renewing access. Try again shortly."));
                    }
                    (
                        ProviderClient::with_direct_protocol(
                            "https://api.openai.com",
                            a.access.clone(),
                            ProviderProtocol::OpenAiResponses,
                        )
                        .map_err(error)?
                        .without_explicit_prompt_cache(),
                        true,
                    )
                }
                id @ ("openai" | "google" | "anthropic") => {
                    let route = direct(
                        id,
                        pool.current()
                            .and_then(profiles::Profile::key)
                            .map(str::to_owned),
                    )?;
                    route.admit_model(model)?;
                    (route.build_client().map_err(error)?, id == "openai")
                }
                "openrouter" => (Self::router_for(&pool)?, false),
                "zai" => return Err(invalid(presets::RETIRED_ZAI)),
                "go" => (
                    self.compatible_for("go", &pool)?
                        .with_opencode_go_session(sid)
                        .map_err(error)?,
                    false,
                ),
                id if id == "compatible" || presets::find(id).is_some() || custom::is_id(id) => {
                    (self.compatible_for(id, &pool)?, false)
                }
                _ => return Err(invalid("Unknown connection. Open /connect.")),
            },
        };
        let client = if responses {
            // The engine owns one live Responses exchange. A daemon-wide
            // cache would survive rewinds and reuse journal positions.
            client.with_stateless_tools(Default::default())
        } else {
            client
        };
        let client = if let Some(id) = connection {
            self.settings.accounts.bind(client, id, model, &pool)?
        } else {
            client
        };
        Ok(Some(client))
    }
}

#[cfg(test)]
mod folderless_tests;
#[cfg(test)]
mod plan_tests;
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn paired(root: &Path) -> Daemon {
        let mut daemon = Daemon::new(DaemonConfig::loopback(root)).unwrap();
        daemon.settings = Arc::new(Settings::new(root, Some("test-ui".into())));
        daemon
    }
    #[tokio::test]
    async fn project_history_only_previews_matching_paired_conversations() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        let mut j = Journal::new(root.path(), "s_preview").unwrap();
        j.emit("meta", json!({"cwd":cwd.path(),"model":"fixture"}))
            .unwrap();
        let mut p = json!({"control":"test-ui","op":"history","cwd":cwd.path()});
        assert_eq!(d.settings_request(&p).await.unwrap()["sessions"], json!([]));
        j.emit("user", json!({"text":"First question\nSecond line"}))
            .unwrap();
        assert_eq!(
            d.settings_request(&p).await.unwrap()["sessions"][0]["title"],
            "First question"
        );
        assert_eq!(d.sessions()[0].title, "First question");
        p["cwd"] = json!(root.path());
        assert_eq!(d.settings_request(&p).await.unwrap()["sessions"], json!([]));
        p["cwd"] = json!(cwd.path());
        p["control"] = json!("unpaired");
        assert!(d.settings_request(&p).await.is_err());
    }
    #[tokio::test]
    async fn subagent_threads_never_become_conversations_but_forks_do() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let daemon = paired(root);
        let mut parent = Journal::create_session(root, "parent", root, None, "fixture").unwrap();
        parent
            .emit("user", json!({"text":"Parent prompt"}))
            .unwrap();
        parent.fork("fork", None).unwrap();
        for id in ["parent-sub-turn_1-1", "marked"] {
            parent
                .emit("subagent_spawn", json!({"session_id":id,"handle":id}))
                .unwrap();
            let mut child = Journal::new(root, id).unwrap();
            let mut meta = json!({"cwd":root,"parent":"parent","model":"fixture"});
            if id == "marked" {
                meta["subagent"] = json!(true);
                meta["subagent_handle"] = json!(id);
            }
            child.emit("meta", meta).unwrap();
            child.emit("user", json!({"text":"Child prompt"})).unwrap();
            child.emit("turn_end", json!({"reason":"done"})).unwrap();
            daemon.attach(&json!({"session_id":id})).unwrap();
        }
        let listed = daemon.sessions();
        assert_eq!(listed.len(), 2);
        assert!(listed
            .iter()
            .all(|s| matches!(s.session_id.as_str(), "parent" | "fork")));
        let request = json!({"op":"history","control":"test-ui","cwd":root});
        let history = daemon.settings_request(&request).await.unwrap();
        let entries = history["sessions"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries
            .iter()
            .any(|e| e["session_id"] == "parent" && e["has_subagents"] == true));
        assert!(entries
            .iter()
            .any(|e| e["session_id"] == "fork" && e["branched"] == true));
        assert!(!history.to_string().contains("Child prompt"));
    }

    #[tokio::test]
    async fn reference_folder_requires_paired_project_and_excludes_state() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut d = paired(home.path());
        let mut request =
            json!({"op":"reference","control":"test-ui","cwd":project.path(),"path":other.path()});
        assert!(d.settings_request(&request).await.is_err());
        d.config.enable_project_effects(project.path()).unwrap();
        request["control"] = json!("unpaired");
        assert!(d.settings_request(&request).await.is_err());
        request["control"] = json!("test-ui");
        for path in [
            home.path(),
            project.path(),
            home.path().parent().unwrap(),
            Path::new("relative"),
        ] {
            request["path"] = json!(path);
            assert!(d.settings_request(&request).await.is_err());
        }
        request["path"] = json!(other.path());
        let result = d.settings_request(&request).await.unwrap();
        assert!(result["reference"]["name"]
            .as_str()
            .unwrap()
            .starts_with("@ref-"));
        let old = Arc::downgrade(d.settings.reference.lock().unwrap().as_ref().unwrap());
        request["path"] = Value::Null;
        assert!(d.settings_request(&request).await.unwrap()["reference"].is_null());
        assert!(old.upgrade().is_none());
    }

    #[test]
    fn adaptive_steps_require_explicit_unambiguous_consent() {
        let auto = json!({"mode":"adaptive"});
        assert_eq!(selected_steps(&auto, None).unwrap(), 0);
        assert!(selected_steps(&auto, Some(120))
            .unwrap_err()
            .to_string()
            .contains("KEPIK_MAX_STEPS"));
        for invalid in [
            json!({"steps":0}),
            json!({"mode":"adaptive","steps":10}),
            json!({"mode":"other"}),
            json!({}),
        ] {
            assert!(selected_steps(&invalid, None).is_err());
        }
        assert_eq!(
            selected_steps(&json!({"steps":u32::MAX}), None).unwrap(),
            u32::MAX
        );
    }

    #[tokio::test]
    async fn settings_requires_paired_client() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        assert!(d.settings_request(&json!({"op":"status"})).await.is_err());
        assert!(d
            .settings_request(&json!({"op":"steps","control":"wrong","steps":50}))
            .await
            .is_err());
        assert!(d
            .settings_request(&json!({"op":"steps","control":"test-ui","steps":0}))
            .await
            .is_err());
        let configured = kepik_core::budget::TurnBudget::from_env().max_steps;
        assert_eq!(d.settings.steps(), configured.unwrap_or_default());
        assert_eq!(
            d.settings.account_info()["steps"],
            configured.unwrap_or_default()
        );
        let auto = d
            .settings_request(&json!({"op":"steps","control":"test-ui","mode":"adaptive"}))
            .await;
        if configured.is_none() {
            assert_eq!(auto.unwrap()["steps"], 0);
            assert_eq!(d.settings.steps(), 0);
        } else {
            assert!(auto.is_err());
        }
        let reply = d
            .settings_request(&json!({"op":"steps","control":"test-ui","steps":300}))
            .await
            .unwrap();
        assert_eq!(reply["steps"], 300);
    }
    #[tokio::test]
    async fn paired_model_switch_keeps_history_scope_and_rejects_unlisted_choices() {
        for folderless in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let cwd = tempfile::tempdir().unwrap();
            let mut cfg = DaemonConfig::loopback(root.path());
            cfg.folderless = folderless;
            let mut d = Daemon::new(cfg).unwrap();
            d.settings = Arc::new(Settings::new(root.path(), Some("test-ui".into())));
            d.settings.fixture_key("go", "fixture-key");
            let path = (!folderless).then_some(cwd.path());
            let created = d.start_paired_session(path, "previous", "go").unwrap();
            let sid = created["session_id"].as_str().unwrap();
            let mut j = d.open_client_journal(sid).unwrap();
            j.emit("turn_start", json!({"turn_id":"t"})).unwrap();
            j.emit("user", json!({"text":"First question"})).unwrap();
            j.emit("assistant", json!({"text":"First answer"})).unwrap();
            j.emit("turn_end", json!({"turn_id":"t","reason":"done"}))
                .unwrap();
            let n = j.event_count();
            let mut p = json!({"op":"connect","control":"test-ui","provider":"go","model":"fixture","session_id":sid,"cwd":path});
            d.settings_request(&p).await.unwrap();
            p["op"] = json!("switch_model");
            p["model"] = json!("unlisted");
            assert!(d.settings_request(&p).await.is_err());
            p["model"] = json!("fixture");
            p["control"] = json!("wrong");
            assert!(d.settings_request(&p).await.is_err());
            p["control"] = json!("test-ui");
            let lease = j.try_acquire_turn_lease().unwrap();
            assert!(d.settings_request(&p).await.is_err());
            drop(lease);
            let accepted = d.settings_request(&p).await.unwrap();
            assert_eq!(accepted["session_id"], sid);
            assert_eq!(accepted["accepted"], true);
            let after = d.open_client_journal(sid).unwrap();
            assert_eq!(after.event_count(), n + 1);
            assert_eq!(after.meta()["model"], "fixture");
            assert_eq!(after.meta()["connection"], "go");
            assert_eq!(after.is_folderless().unwrap(), folderless);
            assert_eq!(after.events()[2].get("text").unwrap(), "First question");
            assert_eq!(d.sessions().len(), 1);
        }
    }

    #[tokio::test]
    async fn settings_uses_the_current_key_without_recording_it_in_sessions() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings.fixture_key("go", "first-fixture");
        d.settings_request(
            &json!({"control":"test-ui","op":"connect","provider":"go","model":"fixture"}),
        )
        .await
        .unwrap();
        let reply = d
            .settings_request(&json!({
                "control":"test-ui","op":"start","provider":"go","model":"fixture","cwd":cwd.path()
            }))
            .await
            .unwrap();
        let sid = reply["session_id"].as_str().unwrap();
        let journal = d.open_client_journal(sid).unwrap();
        let meta = journal.meta();
        assert!(journal.read_all().unwrap()[0]
            .get("connection_identity")
            .is_none());
        assert!(!json!(meta).to_string().contains("first-fixture"));
        assert!(d.selected_client(sid, &meta, "fixture").unwrap().is_some());
        d.settings.fixture_key("go", "second-fixture");
        assert!(d.selected_client(sid, &meta, "fixture").unwrap().is_some());
        let again = json!({"control":"test-ui","op":"repeat","session_id":sid,"cwd":cwd.path()});
        let next = d.settings_request(&again).await.unwrap();
        assert_ne!(next["session_id"], sid);
        let fresh = d
            .open_client_journal(next["session_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(fresh.meta(), meta);
        assert_eq!(fresh.read_all().unwrap().len(), 1);
        let mut elsewhere = again.clone();
        elsewhere["cwd"] = json!(root.path());
        assert!(d.settings_request(&elsewhere).await.is_err());
    }

    #[tokio::test]
    async fn chatgpt_legacy_session_uses_active_login_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let sid = "s_legacy";
        let model = "fixture-model";
        let mut j = Journal::new(root.path(), sid).unwrap();
        j.emit(
            "meta",
            json!({
                "connection":"chatgpt","connection_identity":"previous-login",
                "model":model,"cwd":cwd.path(),"parent":null
            }),
        )
        .unwrap();
        j.emit("user", json!({"text":"Fixture history"})).unwrap();
        drop(j);

        let d = paired(root.path());
        let meta = d.open_client_journal(sid).unwrap().meta();
        d.settings
            .accounts
            .fixture("chatgpt", Some(Credential::ChatGpt(Account::fixture())));
        let client = d.selected_client(sid, &meta, model).unwrap().unwrap();
        assert_eq!(
            client.resolved_protocol(model).unwrap(),
            ProviderProtocol::OpenAiResponses
        );
        assert!(
            !client.explicit_prompt_cache_enabled(),
            "ChatGPT plan routes must disable explicit prompt caching"
        );
        let reply = d
            .settings_request(&json!({
                "control":"test-ui","op":"repeat","session_id":sid,"cwd":cwd.path()
            }))
            .await
            .unwrap();
        let fresh = d
            .open_client_journal(reply["session_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(fresh.meta()["connection"], "chatgpt");
        assert_eq!(fresh.meta()["model"], model);
        let events = fresh.read_all().unwrap();
        assert_eq!(events.len(), 1);
        assert!(events[0].get("connection_identity").is_none());
        let original = d.open_client_journal(sid).unwrap();
        assert_eq!(original.meta(), meta);
        let events = original.read_all().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0].get("connection_identity").and_then(Value::as_str),
            Some("previous-login")
        );

        // Never substitute a separately billed API key when the plan signs out.
        d.settings.accounts.fixture("chatgpt", None);
        d.settings.fixture_key("openai", "fixture-api");
        assert!(d.selected_client(sid, &meta, model).is_err());
    }

    #[tokio::test]
    async fn chatgpt_plan_disables_explicit_cache_while_openai_api_keeps_it() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings
            .accounts
            .fixture("chatgpt", Some(Credential::ChatGpt(Account::fixture())));
        d.settings.fixture_key("openai", "fixture-api");

        let chatgpt_meta = serde_json::json!({
            "connection": "chatgpt",
            "model": "gpt-6.2-sol",
            "cwd": cwd.path(),
            "parent": null
        })
        .as_object()
        .unwrap()
        .clone();
        let chatgpt_client = d
            .selected_client("s_chatgpt", &chatgpt_meta, "gpt-6.2-sol")
            .unwrap()
            .unwrap();
        assert!(!chatgpt_client.explicit_prompt_cache_enabled());

        let openai_meta = serde_json::json!({
            "connection": "openai",
            "model": "gpt-6.2-sol",
            "cwd": cwd.path(),
            "parent": null
        })
        .as_object()
        .unwrap()
        .clone();
        let openai_client = d
            .selected_client("s_openai", &openai_meta, "gpt-6.2-sol")
            .unwrap()
            .unwrap();
        assert!(openai_client.explicit_prompt_cache_enabled());
    }

    #[tokio::test]
    async fn chatgpt_start_records_the_selected_model_without_an_account() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings
            .accounts
            .fixture("chatgpt", Some(Credential::ChatGpt(Account::fixture())));
        d.settings.store_catalog(Catalog {
            provider: "chatgpt".into(),
            active: d.settings.accounts.pool("chatgpt").unwrap().active,
            revision: uuid::Uuid::nil(),
            models: vec![json!({"id":"fixture-model"})],
            detail_endpoint_unsupported: false,
            created: Instant::now(),
        });
        let mut p = json!({"op":"start","control":"test-ui","provider":"chatgpt","model":"unlisted","cwd":cwd.path()});
        assert!(d.settings_request(&p).await.is_err());
        p["model"] = json!("fixture-model");
        let reply = d.settings_request(&p).await.unwrap();
        let sid = reply["session_id"].as_str().unwrap();
        let journal = d.open_client_journal(sid).unwrap();
        let meta = journal.meta();
        assert_eq!(meta["connection"], "chatgpt");
        assert!(journal.read_all().unwrap()[0]
            .get("connection_identity")
            .is_none());
        assert!(!json!(meta).to_string().contains("fixture-access"));
        assert!(d
            .selected_client(sid, &meta, "fixture-model")
            .unwrap()
            .is_some());
        assert!(!d
            .settings
            .account_info()
            .to_string()
            .contains("fixture-access"));
    }
    #[tokio::test]
    async fn openrouter_uses_active_settings_even_with_legacy_metadata() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        let meta = json!({"connection":"openrouter","connection_identity":"previous-login"});
        let select = || d.selected_client("s_test", meta.as_object().unwrap(), "fixture");
        assert!(select().is_err());
        d.settings.fixture_key("openrouter", "fixture-router");
        assert!(select().unwrap().is_some());
        d.settings.accounts.fixture("openrouter", None);
        assert!(select().is_err());
    }

    #[tokio::test]
    #[ignore = "requires Windows DPAPI or WSL interop"]
    async fn settings_restore_and_forget_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let request = json!({"control":"test-ui","op":"save_key","provider":"go","key":"synthetic-fixture-key"});
        let d = paired(root.path());
        let result = d.settings_request(&request).await.unwrap();
        assert!(!result.to_string().contains("synthetic-fixture-key"));
        d.settings.remember("chatgpt", &Account::fixture());
        d.settings
            .remember("openrouter", &("binding", "fixture-router"));
        drop(d);
        let d = paired(root.path());
        assert_eq!(
            d.settings.saved("go").as_deref(),
            Some("synthetic-fixture-key")
        );
        assert!(d
            .settings
            .accounts
            .pool("chatgpt")
            .unwrap()
            .current()
            .unwrap()
            .account()
            .unwrap()
            .valid());
        assert_eq!(
            d.settings.saved("openrouter").as_deref(),
            Some("fixture-router")
        );
        assert!(d.router_client().is_ok());
        d.settings.remember("openrouter", &"fixture-rotated");
        d.settings_request(&json!({"op":"forget_key","provider":"go","control":"test-ui"}))
            .await
            .unwrap();
        drop(d);
        let d = paired(root.path());
        assert!(d.settings.saved("go").is_none());
        assert_eq!(
            d.settings.saved("openrouter").as_deref(),
            Some("fixture-rotated")
        );
        d.settings_request(&json!({"op":"connect","provider":"forget_router","control":"test-ui"}))
            .await
            .unwrap();
        assert!(d.router_client().is_err());
        assert!(paired(root.path()).router_client().is_err());
    }
}

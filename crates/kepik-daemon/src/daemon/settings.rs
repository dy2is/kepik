//! Conversations select a provider and model. The paired launcher's settings
//! supply that provider's active credentials when each turn starts.
use super::*;
use crate::{catalog::ProviderEndpoint, presets, vault};
use std::path::PathBuf;
mod custom;
mod facts;
mod overrides;
pub(super) use facts::ModelInputs;
mod library;
mod profiles;
use profiles::{Accounts, Credential, Pool};

use crate::provider_routes::resolve_first_party_route_os;
use crate::sign_in::{self, Account};
use kepik_core::provider::{ModelLimits, ProviderError, ProviderProtocol};
use kepik_core::tools::runtime::ReferenceFolder;
use std::collections::BTreeMap;
use std::time::Instant;

const MAX_CACHED_CATALOGS: usize = 32;
const MODEL_SELECTION_TTL: std::time::Duration = std::time::Duration::from_secs(300);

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
    detections: Mutex<BTreeMap<CatalogKey, facts::Detection>>,
    own_facts: Mutex<overrides::Cached>,
    learned_reasoning: kepik_core::provider::LearnedReasoning,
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
    // Typing an ID authorizes just that picker choice. It is not a new
    // discovery result and must not discard or renew existing model limits.
    manual_selection: Option<(String, Instant)>,
    models: Vec<Value>,
    // Keep an exact-ID limit separate from current metadata. Repeated outages
    // must not renew its age or turn the fallback into a newly discovered fact.
    fallback_windows: BTreeMap<String, (Instant, u64)>,
    detail_endpoint_unsupported: bool,
    created: Instant,
}

fn catalog_access_denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Access denied. Check the key and server.",
    )
}

fn model_limits(entry: &Value) -> ModelLimits {
    let positive = |name: &str| entry[name].as_u64().filter(|n| *n > 0);
    ModelLimits {
        context_length: positive("context_length"),
        max_input_tokens: positive("max_input_tokens"),
        max_output_tokens: positive("max_output_tokens"),
        ..Default::default()
    }
}

fn model_window(entry: &Value) -> Option<u64> {
    model_limits(entry).window()
}

// Older selections and known-name fallbacks provide a planning window only.
// They never authorize an adapter to change its actual output limit.
fn planning_window(window: u64) -> ModelLimits {
    ModelLimits {
        fallback_window: Some(window),
        ..ModelLimits::default()
    }
}

/// One dispatch snapshot. Only the unbound default needs its endpoint again
/// for the controller adapters. Never serialize or log this structure.
pub(super) struct TurnRoute {
    pub(super) client: ProviderClient,
    pub(super) inputs: ModelInputs,
    pub(super) limits: ModelLimits,
    pub(super) default_endpoint: Option<ProviderEndpoint>,
}

impl TurnRoute {
    fn new(client: ProviderClient, model: &str, limits: Option<ModelLimits>) -> Self {
        let mut limits = limits.unwrap_or_default();
        if limits.window().is_none() {
            limits.fallback_window = kepik_core::context_budget::known_model_context_window(model);
        }
        Self {
            client,
            limits,
            inputs: ModelInputs::default(),
            default_endpoint: None,
        }
    }
}

impl Catalog {
    fn selected_at(&self) -> Instant {
        self.manual_selection
            .as_ref()
            .map_or(self.created, |(_, at)| *at)
    }

    fn retain_transient_windows(&mut self, previous: &Self) {
        for row in &self.models {
            if row["detail_transient"] != true || model_window(row).is_some() {
                continue;
            }
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let known = previous.fallback_windows.get(id).copied().or_else(|| {
                previous
                    .models
                    .iter()
                    .find(|m| m["id"] == id)
                    .and_then(model_window)
                    .map(|w| (previous.created, w))
            });
            if let Some(window) = known.filter(|(at, _)| at.elapsed() < MODEL_SELECTION_TTL) {
                self.fallback_windows.insert(id.to_owned(), window);
            }
        }
    }
}

fn active_catalog<'a>(cache: &'a CatalogCache, id: &str, pool: &Pool) -> Option<&'a Catalog> {
    cache
        .get(&(id.to_owned(), pool.active, pool.revision))
        .or_else(|| {
            // A renewed first-party credential may change the revision while
            // retaining its account. A custom or compatible revision can
            // represent a different destination.
            if id == "compatible" || custom::is_id(id) {
                return None;
            }
            cache
                .values()
                .filter(|c| c.provider == id && c.active == pool.active)
                .max_by_key(|c| c.selected_at())
        })
}

fn name(id: &str) -> &'static str {
    match id {
        "chatgpt" => "Using ChatGPT plan",
        "openai" => "OpenAI API",
        "anthropic" => "Anthropic API",
        "google" => "Gemini API",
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
        self.cache_catalog(entry, false);
    }

    fn cache_catalog(&self, mut entry: Catalog, background: bool) {
        let key = (entry.provider.clone(), entry.active, entry.revision);
        let mut guard = self.catalog.lock().unwrap();
        if background {
            if let Some(known) = guard.get_mut(&key) {
                // A typed ID leaves an empty list behind. Fill it, and keep
                // the choice it stands for.
                if known.models.is_empty() {
                    known.models = entry.models;
                    known.detail_endpoint_unsupported = entry.detail_endpoint_unsupported;
                    known.created = entry.created;
                }
                return;
            }
        }
        if entry.manual_selection.is_some() {
            if let Some(previous) = guard.get_mut(&key) {
                previous.manual_selection = entry.manual_selection;
                return;
            }
            entry.models.clear();
        } else if let Some(previous) = guard.get(&key) {
            entry.retain_transient_windows(previous);
        }
        if guard.len() >= MAX_CACHED_CATALOGS && !guard.contains_key(&key) {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, cached)| cached.selected_at())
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

    #[cfg(test)]
    fn cached_context_window(&self, provider_id: &str, model: &str) -> Option<u64> {
        let pool = self.accounts.pool(provider_id).ok()?;
        self.limits_for_pool(provider_id, &pool, model)?.window()
    }

    fn limits_for_pool(&self, provider_id: &str, pool: &Pool, model: &str) -> Option<ModelLimits> {
        let guard = self.catalog.lock().unwrap();
        let catalog = active_catalog(&guard, provider_id, pool)?;

        if let Some(entry) = catalog
            .models
            .iter()
            .find(|entry| entry["id"].as_str() == Some(model))
        {
            let mut limits = model_limits(entry);
            if catalog.revision != pool.revision {
                // A credential renewal can reuse a planning window for the
                // same account, never a new hard cap on response length.
                return limits.window().map(planning_window);
            }
            if limits.window().is_none() {
                if let Some((_, window)) = catalog
                    .fallback_windows
                    .get(model)
                    .filter(|(at, _)| at.elapsed() < MODEL_SELECTION_TTL)
                {
                    limits.fallback_window = Some(*window);
                }
            }
            return (limits != ModelLimits::default()).then_some(limits);
        }
        if catalog
            .manual_selection
            .as_ref()
            .is_some_and(|(selected, _)| selected == model)
        {
            return None;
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
            return model_window(entry).map(planning_window);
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
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        model_window(first).map(planning_window)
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
        match overrides::load(&self.home) {
            Ok(table) => info["overrides"] = overrides::public(&table),
            Err(_) => info["notice"] = json!(overrides::UNREADABLE),
        }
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
        // Only a switching preference keeps the same account and destination.
        let mut same_account = None;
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
                        let previous = pool.revision;
                        pool.enable(enabled)?;
                        same_account = Some((pool.active, previous, pool.revision));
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
        {
            let mut cache = self.catalog.lock().unwrap();
            let kept = same_account.and_then(|(active, previous, revision)| {
                let mut catalog = cache.remove(&(id.to_owned(), active, previous))?;
                catalog.revision = revision;
                Some(((id.to_owned(), active, revision), catalog))
            });
            cache.retain(|(p, _, _), _| p != id);
            cache.extend(kept);
        }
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
            return Ok(Pool::compatible(
                &self.model_catalog.resolve_endpoint(&self.config),
            ));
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

    #[cfg(test)]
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
            let endpoint = self.model_catalog.resolve_endpoint(&self.config);
            if Pool::compatible(&endpoint).revision != pool.revision {
                return Err(invalid("Account changed. Load models again."));
            }
            return self.compatible_at(&endpoint);
        } else {
            return Err(invalid("Unknown provider."));
        };
        ProviderClient::with_direct_protocol(base, key, ProviderProtocol::OpenAi)
            .map_err(|_| invalid("Check KEPIK_BASE_URL and the compatible endpoint configuration."))
    }

    fn compatible_at(&self, endpoint: &ProviderEndpoint) -> io::Result<ProviderClient> {
        if self.config.first_party_route().is_some() {
            return Err(invalid(
                "Unset KEPIK_PROVIDER before selecting a compatible endpoint.",
            ));
        }
        ProviderClient::with_direct_protocol(
            &endpoint.base_url,
            &endpoint.api_key,
            ProviderProtocol::OpenAi,
        )
        .map_err(|_| invalid("Check KEPIK_BASE_URL and the compatible endpoint configuration."))
    }

    async fn connect_models(
        &self,
        id: &str,
        pool: &Pool,
        read: custom::CatalogRead,
    ) -> io::Result<kepik_core::provider::DiscoveredModels> {
        let unavailable = |error: ProviderError| {
            if matches!(error.http_status(), Some(401 | 403)) {
                catalog_access_denied()
            } else {
                invalid("Cannot load this provider's models. Check access and connectivity.")
            }
        };
        let discover = |client: ProviderClient| async move {
            let (previous, detail_unsupported) = self.settings.cached_catalog_hint(id, pool, read);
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

    /// The provider protocol can disable the workspace loop independently
    /// of the folder and permission grants. Keep the default route unbound
    /// and inspect no account credentials when reattaching a saved chat.
    pub(super) fn connection_workspace_tools(&self, id: &str, model: &str) -> bool {
        if self.tools_refused(id, model) {
            return false;
        }
        match id {
            // endpoint_route enables stateless tools on direct Responses, and
            // every other first-party route carries them itself.
            "" => {
                self.config.first_party_route().is_some()
                    || !ProviderClient::text_only_route(None, model)
            }
            _ => true,
        }
    }

    pub(super) fn with_default_provider(&self, mut info: Value) -> Value {
        let endpoint = self.model_catalog.resolve_endpoint(&self.config);
        let model = self.configured_default_model();
        info["default_workspace_tools"] = json!(self.connection_workspace_tools("", &model));
        info["default_model"] = json!(model);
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
            Some("save_provider") => self.save_provider(p),
            Some("set_model_override") => self.set_model_override(p),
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
            // Browser sign-in belongs to the standard Desktop account worker.
            Some("connect") => {
                self.connect_provider_models(p, id, self.admin_session.is_none())
                    .await
            }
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
        self.send_model_choice(sid, model.into(), Some(id.into()))
            .await
    }

    pub(crate) fn describe_switch(&self, result: &mut Value, id: &str, model: &str) {
        result["provider"] = json!(id);
        result["connection_name"] = json!(self.settings.route_name(id));
        result["connection_workspace_tools"] = json!(self.connection_workspace_tools(id, model));
        if custom::is_id(id) {
            result["custom_provider_id"] = json!(id);
        }
    }

    pub(super) fn has_cached_catalog_model(&self, id: &str, model: &str) -> io::Result<bool> {
        let pool = self.provider_pool(id)?;
        let catalog_guard = self.settings.catalog.lock().unwrap();
        Ok(active_catalog(&catalog_guard, id, &pool).is_some_and(|c| {
            c.selected_at().elapsed() < MODEL_SELECTION_TTL
                && match &c.manual_selection {
                    Some((selected, _)) => selected == model,
                    None => c
                        .models
                        .iter()
                        .any(|entry| entry["id"] == model && entry["chat"] != false),
                }
        }))
    }

    pub(super) async fn connect_provider_models(
        &self,
        p: &Value,
        id: &str,
        allow_browser_login: bool,
    ) -> io::Result<Value> {
        if id == "chatgpt" {
            self.provider_pool(id)?;
            self.settings
                .accounts
                .prepare_chatgpt_catalog(allow_browser_login)
                .await?;
        } else if id == "openrouter"
            && allow_browser_login
            && self.provider_pool(id)?.accounts.is_empty()
        {
            self.settings.accounts.add_account(id, None, false).await?;
        }
        let pool = self.provider_pool(id)?;
        let manual = p["model"]
            .as_str()
            .filter(|_| presets::find(id).is_some() || id == "compatible" || custom::is_id(id));
        let discovered = if let Some(model) = manual {
            require_real_model(Some(model))?;
            if !kepik_core::provider::is_valid_catalog_model_id(model) {
                return Err(invalid("Check the model ID."));
            }
            self.compatible_for(id, &pool)?;
            Ok(kepik_core::provider::DiscoveredModels {
                models: vec![json!({"id":model})],
                ..Default::default()
            })
        } else {
            let read = if p["refresh"] != true {
                custom::CatalogRead::Open
            } else if p["manual_reload"] == true {
                custom::CatalogRead::Reload
            } else {
                custom::CatalogRead::Automatic
            };
            self.connect_models(id, &pool, read).await
        };
        let current = self.provider_pool(id)?;
        if current.active != pool.active || current.revision != pool.revision {
            return Err(invalid("Account changed. Load models again."));
        }
        let discovered = discovered.and_then(|list| {
            if list.models.is_empty() {
                Err(invalid("No models available for this account."))
            } else {
                Ok(list)
            }
        });
        // A custom server can still be opened with manual IDs during an
        // outage. Reopening must not replace a fresh remote list (and its
        // limits), or restart its selection clock.
        let manual_fallback = custom::is_id(id)
            && discovered
                .as_ref()
                .is_ok_and(|list| list.partial && list.models.iter().all(|m| m["manual"] == true));
        let refresh = p["refresh"] == true;
        // A periodic refresh may use the same verified fallback as a manual
        // reload. Only the manual request bypasses discovery hints above.
        let picker_reload = refresh && p["prefer_provider"] == true;
        let failed_reload = picker_reload
            && discovered
                .as_ref()
                .is_err_and(|e| e.kind() != io::ErrorKind::PermissionDenied);
        if manual_fallback || failed_reload {
            let mut cache = self.settings.catalog.lock().unwrap();
            if let Some(previous) = cache
                .get_mut(&(id.to_owned(), pool.active, pool.revision))
                .filter(|c| !manual_fallback || c.models.iter().any(|m| m["manual"] != true))
            {
                if (!refresh || picker_reload)
                    && (manual_fallback || previous.manual_selection.is_none())
                    && previous.created.elapsed() < MODEL_SELECTION_TTL
                {
                    // Every listed row can be picked again, as after any
                    // successful read. A typed ID only narrowed the last one.
                    previous.manual_selection = None;
                    // The terminal client replaces its whole account view
                    // with each reply. Never answer with the list alone.
                    let mut response = self.settings.account_info();
                    response["models"] = self.settings.project_models(id, &previous.models);
                    response["reasoning_configurable"] = json!(self.takes_levels(id));
                    response["stale"] = json!(true);
                    if !refresh {
                        response["partial"] = json!(true);
                    }
                    return Ok(response);
                }
                if manual_fallback && refresh {
                    return Err(invalid("Refresh failed. Try again."));
                }
            }
        }
        let discovered = discovered?;
        let mut info = self.settings.account_info();
        info["partial"] = json!(discovered.partial);
        info["models"] = self.settings.project_models(id, &discovered.models);
        info["reasoning_configurable"] = json!(self.takes_levels(id));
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
        let created = Instant::now();
        let first_list = manual.is_none()
            && self.is_chat_connection(id)
            && active_catalog(&self.settings.catalog.lock().unwrap(), id, &pool)
                .is_none_or(|known| known.models.is_empty());
        self.settings.store_catalog(Catalog {
            provider: id.into(),
            active: pool.active,
            revision: pool.revision,
            manual_selection: manual.map(|id| (id.to_owned(), created)),
            models: discovered.models,
            fallback_windows: BTreeMap::new(),
            detail_endpoint_unsupported: discovered.detail_endpoint_unsupported,
            created,
        });
        if first_list {
            // Conversations opened before this list knew nothing of their model.
            self.publish_model_settings(id, None);
        }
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
        if let Some(facts) = self.facts_snapshot(connection, model) {
            meta["model_facts"] = facts;
        }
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

    /// Preflight for starting, repeating or switching a saved conversation.
    /// The unbound default has no selected connection to validate.
    fn selected_client(
        &self,
        sid: &str,
        meta: &Map<String, Value>,
        model: &str,
    ) -> io::Result<Option<ProviderClient>> {
        if !meta.contains_key("connection") && self.config.first_party_route().is_none() {
            return Ok(None);
        }
        Ok(Some(self.turn_route(sid, meta, model)?.client))
    }

    pub(super) fn turn_route(
        &self,
        sid: &str,
        meta: &Map<String, Value>,
        model: &str,
    ) -> io::Result<TurnRoute> {
        let compatible = match meta.get("connection") {
            None => false,
            Some(value) if value == "compatible" => true,
            Some(value) => {
                let id = value
                    .as_str()
                    .ok_or_else(|| invalid("Invalid connection."))?;
                let pool = self.provider_pool(id)?;
                let route = self.account_route(sid, id, model, &pool)?;
                return Ok(self.fit_route(route, meta, model));
            }
        };
        // Only the compatible connection shares the launch endpoint. Resolve
        // it once, including the credential used as the catalog identity.
        let endpoint = self.model_catalog.resolve_endpoint(&self.config);
        #[cfg(test)]
        let endpoint = match &self.native_responses_fixture {
            Some(fixture) if !compatible && self.config.first_party_route().is_none() => {
                fixture.endpoint()
            }
            _ => endpoint,
        };
        let route = self.endpoint_route(endpoint, compatible, model)?;
        Ok(self.fit_route(route, meta, model))
    }

    fn endpoint_route(
        &self,
        endpoint: ProviderEndpoint,
        compatible: bool,
        model: &str,
    ) -> io::Result<TurnRoute> {
        let default_limits = || self.model_catalog.cached_model_limits(&endpoint, model);
        if compatible {
            let client = self.compatible_at(&endpoint)?;
            let limits = self
                .settings
                .limits_for_pool("compatible", &Pool::compatible(&endpoint), model)
                .or_else(default_limits);
            return Ok(TurnRoute::new(client, model, limits));
        }
        let limits = default_limits();
        if let Some(route) = self.config.first_party_route() {
            route.admit_model(model)?;
            let mut client = route
                .build_client()
                .map_err(|_| invalid("Provider configuration is invalid."))?;
            if route.protocol() == ProviderProtocol::OpenAiResponses {
                client = client.with_stateless_tools(Default::default());
            }
            return Ok(TurnRoute::new(client, model, limits));
        }
        let client = ProviderClient::new(&endpoint.base_url, &endpoint.api_key);
        let mut route = TurnRoute::new(client, model, limits);
        route.default_endpoint = Some(endpoint);
        Ok(route)
    }

    fn account_route(
        &self,
        sid: &str,
        id: &str,
        model: &str,
        pool: &Pool,
    ) -> io::Result<TurnRoute> {
        let error = |_| invalid("Provider configuration is invalid.");
        let client = match id {
            "chatgpt" => {
                let a = pool
                    .current()
                    .and_then(profiles::Profile::account)
                    .filter(|a| a.connected())
                    .ok_or_else(|| invalid("Sign in to ChatGPT in Accounts & models."))?;
                if !a.valid() {
                    return Err(invalid("ChatGPT is renewing access. Try again shortly."));
                }
                ProviderClient::with_direct_protocol(
                    "https://api.openai.com",
                    a.access.clone(),
                    ProviderProtocol::OpenAiResponses,
                )
                .map_err(error)?
                .without_explicit_prompt_cache()
            }
            "openai" | "google" | "anthropic" => {
                let route = direct(
                    id,
                    pool.current()
                        .and_then(profiles::Profile::key)
                        .map(str::to_owned),
                )?;
                route.admit_model(model)?;
                route.build_client().map_err(error)?
            }
            "openrouter" => Self::router_for(pool)?,
            "zai" => return Err(invalid(presets::RETIRED_ZAI)),
            "go" => self
                .compatible_for(id, pool)?
                .with_opencode_go_session(sid)
                .map_err(error)?,
            _ if presets::find(id).is_some() || custom::is_id(id) => {
                self.compatible_for(id, pool)?
            }
            _ => return Err(invalid("Unknown connection. Open /connect.")),
        };
        let client = if matches!(id, "chatgpt" | "openai") {
            // The engine owns one live Responses exchange. A daemon-wide
            // cache would survive rewinds and reuse journal positions.
            client.with_stateless_tools(Default::default())
        } else {
            client
        };
        let client = self.settings.accounts.bind(client, id, model, pool)?;
        // Enabling failover does not change the account. The engine drops
        // hard limits when the selector actually installs a replacement.
        let limits = self.settings.limits_for_pool(id, pool, model);
        Ok(TurnRoute::new(client, model, limits))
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
    async fn workspace_tools_follow_the_actual_default_and_selected_provider() {
        // The same opaque model ID and "Default" label can take either route.
        for (provider, key, other) in [
            ("google", "GEMINI_API_KEY", "openai"),
            ("openai", "OPENAI_API_KEY", "google"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let cwd = tempfile::tempdir().unwrap();
            let mut d = paired(home.path());
            let route = crate::provider_routes::resolve_first_party_route(&|name| match name {
                "KEPIK_PROVIDER" => Some(provider.into()),
                "KEPIK_MODEL" => Some("fixture".into()),
                name if name == key => Some("synthetic-key".into()),
                _ => None,
            })
            .unwrap()
            .unwrap();
            d.config.set_first_party_route(route);
            let status = d.with_default_provider(json!({}));
            assert_eq!(status["default_workspace_tools"], true);
            assert!(!status.to_string().contains("synthetic-key"));

            let sid = "s_route";
            Journal::create_session(home.path(), sid, cwd.path(), None, "fixture").unwrap();
            let check = |label: &str, enabled: bool| {
                let attached = d.attach(&json!({"session_id":sid})).unwrap();
                assert_eq!(attached["connection_name"], label);
                assert_eq!(attached["connection_workspace_tools"], enabled);
                let meta = d.open_client_journal(sid).unwrap().meta();
                let actual = d.turn_route(sid, &meta, "fixture").unwrap();
                assert_eq!(
                    !ProviderClient::text_only_route(Some(&actual.client), "fixture"),
                    enabled
                );
                meta
            };
            let meta = check("Default", true);
            d.settings.fixture_key(other, "synthetic-second-key");
            let switched = d
                .switch_provider_model(sid, meta, other, "fixture")
                .await
                .unwrap();
            assert_eq!(switched["connection_workspace_tools"], true);
            check(name(other), true);
            assert!(!name(other).contains("text"));
            // The person can still switch tools off for one model.
            d.settings_request(&json!({"op":"set_model_override","control":"test-ui",
                "provider":other,"model":"fixture","override":{"tools":false}}))
                .await
                .unwrap();
            check(name(other), false);
        }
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

    #[test]
    fn route_limits_bind_output_to_exact_model_revision_and_account() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings.fixture_key("go", "first-fixture");
        let pool = d.provider_pool("go").unwrap();
        d.settings.store_catalog(Catalog {
            provider: "go".into(), active: pool.active, revision: pool.revision,
            manual_selection: None, fallback_windows: BTreeMap::new(),
            models: vec![
                json!({"id":"org/exact","context_length":131072,"max_input_tokens":8192,"max_output_tokens":733}),
                json!({"id":"input","max_input_tokens":8192,"max_output_tokens":512}),
                json!({"id":"output","max_output_tokens":999}),
                json!({"id":"zero","context_length":0,"max_input_tokens":-1,"max_output_tokens":true}),
            ],
            detail_endpoint_unsupported:true, created:Instant::now()
        });
        let meta = json!({"connection":"go"});
        let limits = |model| {
            d.turn_route("s_test", meta.as_object().unwrap(), model)
                .unwrap()
                .limits
        };
        assert_eq!(
            limits("org/exact"),
            ModelLimits {
                context_length: Some(131072),
                max_input_tokens: Some(8192),
                max_output_tokens: Some(733),
                ..Default::default()
            }
        );
        assert_eq!(limits("org/exact").window(), Some(8192));
        assert_eq!(limits("exact"), planning_window(8192));
        assert_eq!(limits("go/org/exact"), planning_window(8192));
        assert_eq!(
            limits("input"),
            ModelLimits {
                context_length: None,
                max_input_tokens: Some(8192),
                max_output_tokens: Some(512),
                ..Default::default()
            }
        );
        assert_eq!(
            limits("output"),
            ModelLimits {
                max_output_tokens: Some(999),
                ..Default::default()
            }
        );
        for missing in ["zero", "unlisted"] {
            assert_eq!(limits(missing), ModelLimits::default());
        }
        let mut revised = pool;
        revised.revision = uuid::Uuid::new_v4();
        assert_eq!(
            d.settings.limits_for_pool("go", &revised, "org/exact"),
            Some(planning_window(8192))
        );
        d.settings.fixture_key("go", "second-fixture");
        assert_eq!(limits("org/exact"), ModelLimits::default());
    }

    #[test]
    fn turn_route_uses_one_account_snapshot_until_the_account_actually_changes() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        let id = "anthropic";
        let model = "claude-fixture";
        let store = |pool: &Pool, shared: u64, output: u64| {
            d.settings.store_catalog(Catalog {
                provider: id.into(),
                active: pool.active,
                revision: pool.revision,
                manual_selection: None,
                models: vec![json!({
                    "id":model, "context_length":shared, "max_output_tokens":output
                })],
                fallback_windows: BTreeMap::new(),
                detail_endpoint_unsupported: false,
                created: Instant::now(),
            });
        };
        d.settings.fixture_key(id, "fixture-first");
        let first = d.provider_pool(id).unwrap();
        store(&first, 8192, 733);

        // Simulate a manual account change between resolving the pool and
        // binding the transport. The selector still checks it before I/O.
        d.settings.fixture_key(id, "fixture-second");
        let second = d.provider_pool(id).unwrap();
        store(&second, 65536, 4096);
        let previous = d.account_route("s_test", id, model, &first).unwrap();
        assert_eq!(previous.limits.window(), Some(8192));
        assert_eq!(previous.limits.max_output_tokens, Some(733));
        let meta = json!({"connection":id});
        let current = d
            .turn_route("s_test", meta.as_object().unwrap(), model)
            .unwrap();
        assert_eq!(current.limits.window(), Some(65536));
        assert_eq!(current.limits.max_output_tokens, Some(4096));

        let mut switchable = second;
        switchable
            .add(Credential::Key("fixture-backup".into()), None)
            .unwrap();
        switchable.enable(true).unwrap();
        store(&switchable, 8192, 512);
        let route = d.account_route("s_test", id, model, &switchable).unwrap();
        assert_eq!(route.limits.context_length, Some(8192));
        assert_eq!(route.limits.max_output_tokens, Some(512));
    }

    #[tokio::test]
    async fn auto_switch_request_keeps_limits_for_only_the_same_active_account() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        let (id, model) = ("anthropic", "claude-fixture");
        d.settings.fixture_key(id, "fixture-first");
        let backup = {
            let mut edit = d.settings.accounts.edit(id).unwrap();
            let active = edit.pool.active.unwrap();
            edit.pool
                .add(Credential::Key("fixture-backup".into()), None)
                .unwrap();
            let backup = edit.pool.active.unwrap();
            edit.pool.select(active).unwrap();
            edit.commit().unwrap();
            backup
        };
        let pool = d.provider_pool(id).unwrap();
        assert_ne!(pool.active, Some(backup));
        d.settings.store_catalog(Catalog {
            provider: id.into(),
            active: pool.active,
            revision: pool.revision,
            manual_selection: None,
            models: vec![json!({"id":model, "context_length":8192, "max_output_tokens":733})],
            fallback_windows: BTreeMap::new(),
            detail_endpoint_unsupported: false,
            created: Instant::now(),
        });
        let meta = json!({"connection":id});
        let limits = || {
            d.turn_route("s_test", meta.as_object().unwrap(), model)
                .unwrap()
                .limits
        };
        for enabled in [true, false] {
            d.settings_request(&json!({
                "control":"test-ui", "op":"auto_switch", "provider":id, "enabled":enabled
            }))
            .await
            .unwrap();
            assert_eq!(limits().context_length, Some(8192));
            assert_eq!(limits().max_output_tokens, Some(733));
            assert!(d.has_cached_catalog_model(id, model).unwrap());
        }
        d.settings_request(&json!({
            "control":"test-ui", "op":"select_account", "provider":id, "account_id":backup
        }))
        .await
        .unwrap();
        assert_eq!(limits().context_length, None);
        assert_eq!(limits().max_output_tokens, None);
        assert!(!d.has_cached_catalog_model(id, model).unwrap());
    }

    #[tokio::test]
    async fn manual_model_selection_preserves_discovered_windows_without_reopening_other_choices() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings.fixture_key("go", "first-fixture");
        let pool = d.provider_pool("go").unwrap();
        d.settings.store_catalog(Catalog {
            provider: "go".into(),
            active: pool.active,
            revision: pool.revision,
            manual_selection: None,
            fallback_windows: BTreeMap::new(),
            models: vec![
                json!({"id":"org/fixture","context_length":196608}),
                json!({"id":"small","context_length":0,"max_input_tokens":8192}),
            ],
            detail_endpoint_unsupported: true,
            created: Instant::now(),
        });
        let window = |model| d.settings.cached_context_window("go", model);
        assert_eq!(window("other/fixture"), None);
        for id in ["org/fixture", "unlisted"] {
            let reply = d
                .settings_request(&json!({
                    "control":"test-ui","op":"connect","provider":"go","model":id
                }))
                .await
                .unwrap();
            assert_eq!(reply["models"], json!([{"id":id}]));
            assert!(d.has_cached_catalog_model("go", id).unwrap());
            assert!(!d.has_cached_catalog_model("go", "small").unwrap());
            assert_eq!(window("org/fixture"), Some(196_608));
            assert_eq!(window("small"), Some(8192));
            assert_eq!(window("unlisted"), None);
        }
        assert!(!d.has_cached_catalog_model("go", "org/fixture").unwrap());
        d.settings.fixture_key("go", "other-account");
        assert_eq!(window("org/fixture"), None);
        assert!(!d.has_cached_catalog_model("go", "unlisted").unwrap());
    }

    #[test]
    fn manual_selection_does_not_extend_expired_limits_during_a_detail_outage() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings.fixture_key("go", "synthetic-detail-account");
        let pool = d.provider_pool("go").unwrap();
        let now = Instant::now();
        let original = Catalog {
            provider: "go".into(),
            active: pool.active,
            revision: pool.revision,
            manual_selection: None,
            models: vec![json!({"id":"small","max_input_tokens":8192})],
            fallback_windows: BTreeMap::new(),
            detail_endpoint_unsupported: false,
            created: now - MODEL_SELECTION_TTL,
        };
        d.settings.store_catalog(original.clone());
        assert!(!d.has_cached_catalog_model("go", "small").unwrap());

        d.settings.store_catalog(Catalog {
            manual_selection: Some(("typed".into(), now)),
            models: vec![json!({"id":"typed"})],
            created: now,
            ..original.clone()
        });
        assert!(d.has_cached_catalog_model("go", "typed").unwrap());
        assert!(!d.has_cached_catalog_model("go", "small").unwrap());
        assert_eq!(d.settings.cached_context_window("go", "small"), Some(8192));

        d.settings.store_catalog(Catalog {
            models: vec![json!({"id":"small","detail_transient":true})],
            created: now,
            ..original
        });
        assert_eq!(d.settings.cached_context_window("go", "small"), None);
        assert!(!d.has_cached_catalog_model("go", "typed").unwrap());
    }

    #[test]
    fn transient_detail_windows_never_cross_accounts_revisions_or_their_original_expiry() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings.fixture_key("go", "synthetic-detail-account");
        let pool = d.provider_pool("go").unwrap();
        let original = Catalog {
            provider: "go".into(),
            active: pool.active,
            revision: pool.revision,
            manual_selection: None,
            models: vec![json!({"id":"fixture","context_length":8192})],
            fallback_windows: BTreeMap::new(),
            detail_endpoint_unsupported: false,
            created: Instant::now(),
        };
        let outage = Catalog {
            models: vec![json!({"id":"fixture","detail_transient":true})],
            ..original.clone()
        };
        let window = || d.settings.cached_context_window("go", "fixture");
        for (active, revision) in [
            (Some(uuid::Uuid::new_v4()), pool.revision),
            (pool.active, uuid::Uuid::new_v4()),
        ] {
            d.settings.store_catalog(Catalog {
                active,
                revision,
                // On an account renewal, the freshest first-party catalog
                // wins. Create this older observation at a distinct time so
                // random UUID ordering cannot decide which revision is newest.
                created: original.created - std::time::Duration::from_secs(1),
                models: vec![json!({"id":"fixture","context_length":4096})],
                ..original.clone()
            });
            d.settings.store_catalog(outage.clone());
            assert_eq!(window(), None);
        }
        d.settings.store_catalog(original.clone());
        for _ in 0..2 {
            d.settings.store_catalog(outage.clone());
            assert_eq!(window(), Some(8192));
            let mut revised = pool.clone();
            revised.revision = uuid::Uuid::new_v4();
            assert_eq!(d.settings.limits_for_pool("go", &revised, "fixture"), None);
        }
        let key = ("go".to_owned(), pool.active, pool.revision);
        {
            let mut guard = d.settings.catalog.lock().unwrap();
            let prior = &mut guard.get_mut(&key).unwrap().fallback_windows;
            let retained = prior.get_mut("fixture").unwrap();
            assert_eq!(retained.0, original.created);
            retained.0 = Instant::now() - MODEL_SELECTION_TTL;
        }
        assert_eq!(window(), None);
        d.settings.store_catalog(outage);
        assert_eq!(window(), None);
    }

    #[test]
    fn context_window_reuses_a_renewed_account_but_not_a_revised_custom_route() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        for (id, expected) in [
            ("go", Some(48_000)),
            ("custom-11111111111111111111111111111111", None),
        ] {
            d.settings.fixture_key(id, "fixture");
            let pool = d.settings.accounts.pool(id).unwrap();
            d.settings.store_catalog(Catalog {
                provider: id.into(),
                active: pool.active,
                revision: uuid::Uuid::new_v4(),
                manual_selection: None,
                fallback_windows: BTreeMap::new(),
                models: vec![json!({"id":"fixture","context_length":48000})],
                detail_endpoint_unsupported: false,
                created: Instant::now(),
            });
            assert_eq!(d.settings.cached_context_window(id, "fixture"), expected);
            // The provider and model ID can be identical across accounts.
            // Renewal must not transfer a different account's catalog.
            d.settings.fixture_key(id, "other-account");
            assert_eq!(d.settings.cached_context_window(id, "fixture"), None);
        }
    }

    #[tokio::test]
    async fn compatible_refresh_only_restores_a_matching_catalog_during_an_outage() {
        use crate::daemon::native_route_fixture_tests::read_request;
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        let configure = |key: &str| {
            std::fs::write(
                root.path().join("settings.json"),
                json!({"KEPIK_BASE_URL":base,"KEPIK_API_KEY":key}).to_string(),
            )
            .unwrap();
        };
        configure("fixture-key");
        let pool = d.provider_pool("compatible").unwrap();
        let original = Instant::now() - MODEL_SELECTION_TTL / 2;
        d.settings.store_catalog(Catalog {
            provider: "compatible".into(),
            active: pool.active,
            revision: pool.revision,
            manual_selection: None,
            fallback_windows: BTreeMap::new(),
            models: vec![json!({"id":"previous","context_length":8192})],
            detail_endpoint_unsupported: true,
            created: original,
        });
        let server = tokio::spawn(async move {
            for (status, key) in [
                (503, "fixture-key"),
                (401, "fixture-key"),
                (503, "fixture-key"),
                (403, "fixture-key"),
                (503, "other-key"),
            ] {
                let (mut socket, _) = read_request(&listener, "GET /v1/models", key).await;
                let reply = format!(
                    "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let mut request = json!({"control":"test-ui","op":"connect","provider":"compatible",
                                 "refresh":true,"prefer_provider":true});
        for reload in [false, true] {
            request["manual_reload"] = json!(reload);
            let stale = d.settings_request(&request).await.unwrap();
            assert_eq!(stale["stale"], true);
            assert_eq!(stale["models"][0]["id"], "previous");
            let denied = d.settings_request(&request).await.unwrap_err();
            assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(
                denied.to_string(),
                "Access denied. Check the key and server."
            );
            let key = ("compatible".to_owned(), pool.active, pool.revision);
            assert_eq!(d.settings.catalog.lock().unwrap()[&key].created, original);
        }
        configure("other-key");
        request["manual_reload"] = json!(false);
        let changed = d.settings_request(&request).await.unwrap_err();
        assert!(changed
            .to_string()
            .contains("Cannot load this provider's models"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn compatible_catalog_follows_live_endpoint_and_key_for_manual_and_discovered_models() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        let configure = |path: &str, key: &str| {
            std::fs::write(
                root.path().join("settings.json"),
                json!({
                    "KEPIK_BASE_URL": format!("https://fixture.invalid/{path}/v1"),
                    "KEPIK_API_KEY": key,
                })
                .to_string(),
            )
            .unwrap();
        };
        let meta = json!({"connection":"compatible"});
        let window = || {
            d.turn_route("s_test", meta.as_object().unwrap(), "shared")
                .unwrap()
                .limits
                .window()
        };
        configure("a", "fixture-key");
        let initial_endpoint = d.model_catalog.resolve_endpoint(&d.config);
        let first = d.provider_pool("compatible").unwrap();
        d.settings.store_catalog(Catalog {
            provider: "compatible".into(),
            active: first.active,
            revision: first.revision,
            manual_selection: None,
            fallback_windows: BTreeMap::new(),
            models: vec![json!({"id":"shared","context_length":196608})],
            detail_endpoint_unsupported: true,
            created: Instant::now(),
        });
        let connect = json!({
            "control":"test-ui","op":"connect","provider":"compatible","model":"manual"
        });
        let start = json!({
            "control":"test-ui","op":"start","provider":"compatible","model":"manual",
            "cwd":cwd.path()
        });
        d.settings_request(&connect).await.unwrap();
        let started = d.settings_request(&start).await.unwrap();
        let sid = started["session_id"].as_str().unwrap();
        let switch = json!({
            "control":"test-ui","op":"switch_model","provider":"compatible","model":"manual",
            "session_id":sid,"cwd":cwd.path()
        });
        assert_eq!(window(), Some(196_608));
        for (path, key) in [("b", "fixture-key"), ("a", "other-key")] {
            configure(path, key);
            let current = d.provider_pool("compatible").unwrap();
            assert!(d.compatible_for("compatible", &first).is_err());
            // A turn that captured the old identity cannot silently pick
            // limits or the transport path from the replacement endpoint.
            let captured = d
                .endpoint_route(initial_endpoint.clone(), true, "shared")
                .unwrap();
            assert_eq!(captured.limits.window(), Some(196_608));
            assert_eq!(
                captured.client.route_fingerprint("shared"),
                d.compatible_at(&initial_endpoint)
                    .unwrap()
                    .route_fingerprint("shared")
            );
            assert_eq!(window(), None);
            assert_eq!(
                d.settings
                    .cached_catalog_hint("compatible", &current, custom::CatalogRead::Open),
                (Vec::new(), false)
            );
            let count = d.open_client_journal(sid).unwrap().event_count();
            for request in [&start, &switch] {
                let error = d.settings_request(request).await.unwrap_err();
                assert!(error.to_string().contains("refresh its models"));
            }
            assert_eq!(d.open_client_journal(sid).unwrap().event_count(), count);
            d.settings_request(&connect).await.unwrap();
            assert!(d.has_cached_catalog_model("compatible", "manual").unwrap());
            assert_eq!(window(), None);
        }
        configure("a", "fixture-key");
        assert!(d.has_cached_catalog_model("compatible", "manual").unwrap());
        assert_eq!(window(), Some(196_608));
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
            manual_selection: None,
            fallback_windows: BTreeMap::new(),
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

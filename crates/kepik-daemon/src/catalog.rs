//! Read-only provider model catalog for the `models` RPC.
//!
//! The provider endpoint is resolved per request with the maintained
//! settings precedence (daemon-owned `settings.json` > process environment >
//! `DaemonConfig`), so a key or base URL written mid-session is picked up
//! without a restart. Only successful catalogs are cached, briefly, and only
//! for the exact endpoint that produced them. Concurrent misses for one exact
//! endpoint are coalesced onto a single probe: the waiters recheck the
//! exact-endpoint cache instead of dialing the provider again, and the whole
//! wait-and-probe operation is bounded by one
//! [`kepik_core::provider::MODEL_CATALOG_TIMEOUT`] budget. Nothing here mutates
//! journals, sessions, or connection state.

use crate::config::DaemonConfig;
use kepik_core::provider::{
    is_valid_catalog_model_id, validate_endpoint, ModelEntry, ModelLimits, ProviderClient,
    ProviderError, MODEL_CATALOG_TIMEOUT,
};
use kepik_core::storage::redaction::redact_text_full;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub(crate) mod probe_slots;
use probe_slots::{ProbeLease, ProbeSlots, SlotClaim};

/// How long a successful provider catalog is reused for the same endpoint.
pub(crate) const MODEL_CATALOG_CACHE_TTL: Duration = Duration::from_secs(30);
/// Upper bound on the number of distinct endpoints whose in-flight probes may
/// be coalesced at once. A slot is held only by a live probe — the
/// cancellation-safe guard releases it — so a burst of distinct endpoints
/// cannot grow the registry without limit; past the bound a caller probes
/// without coalescing.
const MAX_COALESCED_PROBES: usize = 8;
/// Upper bound on the merged `models` array (provider entries + known models).
///
/// Aligned with the terminal client's own acceptance bound (the TUI keeps at
/// most 512 catalog entries). The daemon must never publish a list longer
/// than the client keeps: the extra entries would be silently dropped by the
/// client while the daemon still claimed to have published them.
pub(crate) const MAX_MODELS_RESULT: usize = 512;
/// Upper bound on the human-readable failure `detail`.
const MAX_DETAIL_CHARS: usize = 160;
/// Detail reported when the provider answered but listed no usable model.
const EMPTY_CATALOG_DETAIL: &str = "provider catalog returned no usable model";

/// A resolved provider endpoint. `Debug` is deliberately not derived so the
/// API key cannot be printed by accident. The API key is part of the identity
/// used to key both the success cache and the in-flight probe registry: two
/// calls are coalesced only when their endpoints match exactly.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ProviderEndpoint {
    pub(crate) base_url: String,
    pub(crate) api_key: String,
}

fn non_blank(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn settings_string(settings: Option<&Value>, key: &str) -> Option<String> {
    non_blank(
        settings
            .and_then(|settings| settings.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned),
    )
}

/// Resolve one setting with settings.json > environment > config precedence.
/// Blank values at any layer count as unset.
fn resolve_setting(
    settings: Option<&Value>,
    environment: &dyn Fn(&str) -> Option<String>,
    key: &str,
    configured: &str,
) -> String {
    settings_string(settings, key)
        .or_else(|| non_blank(environment(key)))
        .or_else(|| non_blank(Some(configured.to_owned())))
        .unwrap_or_default()
}

pub(crate) fn resolve_provider_endpoint(
    settings: Option<&Value>,
    environment: &dyn Fn(&str) -> Option<String>,
    configured_base_url: &str,
    configured_api_key: &str,
) -> ProviderEndpoint {
    ProviderEndpoint {
        base_url: resolve_setting(settings, environment, "KEPIK_BASE_URL", configured_base_url),
        api_key: resolve_setting(settings, environment, "KEPIK_API_KEY", configured_api_key),
    }
}

/// Which ambient sources the catalog may consult when resolving an endpoint.
/// Keeping all three knobs in one policy makes the test policy auditable: a
/// hermetic policy must disable the process environment, settings.json, and
/// the daemon config's provider fields together, or a developer shell can
/// still leak credentials through the layer that was left enabled.
#[derive(Clone, Copy, Debug)]
struct EndpointPolicy {
    read_environment: bool,
    read_settings: bool,
    use_config_provider: bool,
}

impl EndpointPolicy {
    const PRODUCTION: Self = Self {
        read_environment: true,
        read_settings: true,
        use_config_provider: true,
    };
    /// Unit-test daemon policy: the process environment is never consulted,
    /// but the test's explicit settings.json/config fixtures are.
    #[cfg(test)]
    const TEST_DAEMON: Self = Self {
        read_environment: false,
        read_settings: true,
        use_config_provider: true,
    };
    /// Hermetic policy: no environment, no settings.json, no config provider
    /// fields.
    #[cfg(test)]
    const HERMETIC: Self = Self {
        read_environment: false,
        read_settings: false,
        use_config_provider: false,
    };
}

fn read_settings(kepik_home: &Path) -> Option<Value> {
    std::fs::read(kepik_home.join("settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
}

/// Older pickers read only context_length. Keep that display fallback out
/// of the cache: a limit on input alone does not include generated tokens.
fn picker_model(entry: &ModelEntry) -> Value {
    let mut model = serde_json::to_value(entry).unwrap_or_else(|_| json!({"id": entry.id}));
    if let (None, Some(input)) = (entry.context_length, entry.max_input_tokens) {
        model["context_length"] = json!(input);
    }
    model
}

/// Provider entries first (provider order), then known session/default
/// models the provider did not list. Deduplicated by id and bounded.
///
/// Identifiers are validated with the provider parser's own rule
/// (`is_valid_catalog_model_id`): an id is a routing target, not a display
/// label. The session/default ids reach this function from session state and
/// are not filtered by the provider parser, so the rule is applied here too —
/// otherwise the daemon would publish an id the terminal client silently
/// drops.
pub(crate) fn merge_model_results(provider: &[ModelEntry], known: &[String]) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    for entry in provider {
        if models.len() == MAX_MODELS_RESULT {
            return models;
        }
        if !is_valid_catalog_model_id(&entry.id) {
            continue;
        }
        if seen.insert(entry.id.clone()) {
            models.push(picker_model(entry));
        }
    }
    for id in known {
        if models.len() == MAX_MODELS_RESULT {
            break;
        }
        if is_valid_catalog_model_id(id) && seen.insert(id.clone()) {
            models.push(json!({ "id": id }));
        }
    }
    models
}

/// Convert a catalog failure into a short actionable category without
/// trusting provider-supplied text. Even known configuration messages pass
/// through a credential scrubber and an allowlist; callers may also create a
/// `ProviderError::Configuration` from arbitrary text, so echoing it is not
/// safe at this RPC boundary.
pub(crate) fn catalog_failure_detail(error: &ProviderError) -> String {
    let detail = match error {
        ProviderError::Http { status, .. }
        | ProviderError::UsageLimit {
            status: Some(status),
            ..
        } => {
            format!("provider catalog request failed: HTTP {status}")
        }
        ProviderError::Transport(error) if error.is_timeout() => {
            "provider catalog request timed out".into()
        }
        ProviderError::Transport(error) if error.is_connect() => {
            "provider catalog request failed: connection error".into()
        }
        ProviderError::Transport(_) => "provider catalog request failed: transport error".into(),
        ProviderError::Configuration(reason) => safe_configuration_detail(reason),
        ProviderError::Protocol(_) => "provider catalog response was invalid".into(),
        ProviderError::Incomplete(_)
        | ProviderError::Stall { .. }
        | ProviderError::UsageLimit { status: None, .. }
        | ProviderError::Responses(_) => "provider catalog request failed".into(),
    };
    detail.chars().take(MAX_DETAIL_CHARS).collect()
}

fn safe_configuration_detail(reason: &str) -> String {
    // Fixed endpoint validation messages are actionable, but do not echo any
    // arbitrary text supplied by a caller or include URL/key values.
    let safe_reason = match reason {
        reason if reason.contains("no provider endpoint is configured") => {
            "no provider endpoint is configured"
        }
        reason if reason.contains("KEPIK_BASE_URL is not a valid URL") => {
            "KEPIK_BASE_URL is not a valid URL"
        }
        reason if reason.contains("KEPIK_BASE_URL must use http or https") => {
            "KEPIK_BASE_URL must use http or https"
        }
        reason if reason.contains("KEPIK_BASE_URL must not embed credentials") => {
            "KEPIK_BASE_URL must not embed credentials; set KEPIK_API_KEY instead"
        }
        reason if reason.contains("KEPIK_API_KEY contains control characters") => {
            "KEPIK_API_KEY contains control characters"
        }
        _ => "provider settings are invalid",
    };
    // Defense in depth in case a future allowlisted phrase gets expanded.
    format!(
        "provider configuration error: {}",
        redact_text_full(safe_reason)
    )
}
struct CachedCatalog {
    endpoint: ProviderEndpoint,
    fetched_at: Instant,
    // Keep prior limit facts, but never serve a rejected login as fresh.
    access_denied: bool,
    entries: Vec<ModelEntry>,
    // Native labels belong to the exact catalog that supplied the limits.
    native_labels: Vec<Option<String>>,
    facts: BTreeMap<String, Value>,
}

/// What a cold miss learned from the in-flight probe registry.
enum Claimed {
    /// The exact endpoint already has a successful catalog within the TTL.
    Cached(Vec<ModelEntry>),
    /// This call may probe. It owns the registration when `lease` is `Some`;
    /// an ownerless probe (the registry was full) has no waiter to wake.
    Probe {
        lease: Option<ProbeLease<ProviderEndpoint>>,
    },
    /// Another call is already probing this exact endpoint.
    InFlight(watch::Receiver<()>),
}

/// How a cold miss was resolved.
enum ProbeStart {
    /// The exact endpoint already has a fresh catalog: no request is made for
    /// this call.
    Cached(Vec<ModelEntry>),
    /// This call performs the probe.
    Probe {
        lease: Option<ProbeLease<ProviderEndpoint>>,
    },
    /// The call's whole catalog budget elapsed while it waited for another
    /// caller's probe. No request was made for this call, so it does not
    /// probe on its own: the total wait stays inside one catalog deadline
    /// instead of stacking a long wait plus a full retry.
    Exhausted,
    /// Settings changed while this call was waiting for another probe.
    EndpointChanged,
}

/// Per-daemon catalog state: endpoint-resolution policy, a single-entry
/// success cache, and a bounded registry of the probes currently in flight.
///
/// The daemon holds one instance behind an `Arc`, so every concurrent caller
/// observes the same cache and the same in-flight probes.
pub(crate) struct ModelCatalog {
    policy: EndpointPolicy,
    cache: Mutex<Option<CachedCatalog>>,
    /// Probes currently in flight, keyed by the exact endpoint (base URL and
    /// API key). A concurrent miss for an endpoint that is already being
    /// probed waits for that probe instead of dialing the provider again.
    in_flight: ProbeSlots<ProviderEndpoint>,
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self {
            policy: EndpointPolicy::PRODUCTION,
            cache: Mutex::new(None),
            in_flight: ProbeSlots::new(MAX_COALESCED_PROBES),
        }
    }
}

impl ModelCatalog {
    /// Test-only policy for daemons built by `Daemon::new` in unit tests: the
    /// process environment is never consulted, so a developer shell with
    /// `KEPIK_BASE_URL`/`KEPIK_API_KEY` exported cannot leak credentials into a
    /// test daemon. The test's explicit settings.json/config fixtures remain
    /// readable.
    #[cfg(test)]
    pub(crate) fn test_daemon() -> Self {
        Self {
            policy: EndpointPolicy::TEST_DAEMON,
            cache: Mutex::new(None),
            in_flight: ProbeSlots::new(MAX_COALESCED_PROBES),
        }
    }

    /// Hermetic test policy: no process environment, no settings.json, and no
    /// config provider fields. Nothing ambient can become a provider endpoint.
    #[cfg(test)]
    pub(crate) fn without_environment() -> Self {
        Self {
            policy: EndpointPolicy::HERMETIC,
            cache: Mutex::new(None),
            in_flight: ProbeSlots::new(MAX_COALESCED_PROBES),
        }
    }

    pub(crate) fn resolve_endpoint(&self, config: &DaemonConfig) -> ProviderEndpoint {
        if let Some(route) = config.first_party_route() {
            return ProviderEndpoint {
                base_url: route.base_url().into(),
                api_key: route.api_key().into(),
            };
        }
        let settings = if self.policy.read_settings {
            read_settings(&config.kepik_home)
        } else {
            None
        };
        let environment = |key: &str| {
            if self.policy.read_environment {
                std::env::var(key).ok()
            } else {
                None
            }
        };
        let (configured_base_url, configured_api_key) = if self.policy.use_config_provider {
            (
                config.provider_base_url.as_str(),
                config.provider_api_key.as_str(),
            )
        } else {
            ("", "")
        };
        resolve_provider_endpoint(
            settings.as_ref(),
            &environment,
            configured_base_url,
            configured_api_key,
        )
    }

    #[cfg(test)]
    fn cached(&self, endpoint: &ProviderEndpoint) -> Option<Vec<ModelEntry>> {
        self.cached_since(endpoint, None)
    }

    fn cached_since(
        &self,
        endpoint: &ProviderEndpoint,
        since: Option<Instant>,
    ) -> Option<Vec<ModelEntry>> {
        let cache = self
            .cache
            .lock()
            .expect("model catalog cache lock poisoned");
        cache
            .as_ref()
            .filter(|cached| {
                cached.endpoint == *endpoint
                    && !cached.access_denied
                    && since.is_none_or(|start| cached.fetched_at >= start)
                    && cached.fetched_at.elapsed() < MODEL_CATALOG_CACHE_TTL
            })
            .map(|cached| cached.entries.clone())
    }

    pub(crate) fn reported_facts(&self, endpoint: &ProviderEndpoint, model: &str) -> Option<Value> {
        let catalog = self
            .cache
            .lock()
            .expect("model catalog cache lock poisoned");
        let row = catalog
            .as_ref()
            .filter(|cache| cache.endpoint == *endpoint && !cache.access_denied)?
            .facts
            .get(model)?;
        Some(row.clone())
    }

    fn publish(
        &self,
        endpoint: ProviderEndpoint,
        entries: Vec<ModelEntry>,
        native_labels: Vec<Option<String>>,
        facts: BTreeMap<String, Value>,
        checked_at: Instant,
    ) -> bool {
        let mut cache = self
            .cache
            .lock()
            .expect("model catalog cache lock poisoned");
        // Settings I/O stays outside the lock. A different endpoint may
        // already have published while we were checking those settings.
        if cache
            .as_ref()
            .is_some_and(|c| c.endpoint != endpoint && c.fetched_at >= checked_at)
        {
            return false;
        }
        *cache = Some(CachedCatalog {
            endpoint,
            fetched_at: Instant::now(),
            access_denied: false,
            entries,
            native_labels,
            facts,
        });
        true
    }

    #[cfg(test)]
    fn store(&self, endpoint: ProviderEndpoint, entries: Vec<ModelEntry>) {
        assert!(self.publish(
            endpoint,
            entries,
            Vec::new(),
            BTreeMap::new(),
            Instant::now()
        ));
    }

    /// Serve a cold miss from the exact-endpoint cache, or decide who probes.
    ///
    /// Waiters recheck the exact-endpoint success cache after the owner drops
    /// its guard. Failures are never shared. The whole operation is bounded by
    /// the provider's one catalog deadline; a waiter does not start a second
    /// full probe after consuming that budget.
    #[cfg(test)]
    async fn start_probe(
        &self,
        endpoint: &ProviderEndpoint,
        deadline: tokio::time::Instant,
    ) -> ProbeStart {
        self.start_probe_since(endpoint, deadline, None, || true)
            .await
    }

    async fn start_probe_since(
        &self,
        endpoint: &ProviderEndpoint,
        deadline: tokio::time::Instant,
        since: Option<Instant>,
        still_current: impl Fn() -> bool,
    ) -> ProbeStart {
        loop {
            // A wake and the deadline can become ready together. Recheck
            // before each claim, including after an owner releases its slot.
            if tokio::time::Instant::now() >= deadline {
                return ProbeStart::Exhausted;
            }
            match self.claim_probe(endpoint, since) {
                Claimed::Cached(entries) => return ProbeStart::Cached(entries),
                Claimed::Probe { lease } => {
                    return if tokio::time::Instant::now() >= deadline {
                        ProbeStart::Exhausted
                    } else {
                        ProbeStart::Probe { lease }
                    };
                }
                Claimed::InFlight(mut finished) => {
                    if tokio::time::timeout_at(deadline, finished.changed())
                        .await
                        .is_err()
                    {
                        return ProbeStart::Exhausted;
                    }
                    // A discarded owner response must not make a waiter
                    // retry the previous account's URL or key.
                    if !still_current() {
                        return ProbeStart::EndpointChanged;
                    }
                }
            }
        }
    }

    /// Claim the in-flight probe for this exact endpoint, or learn that the
    /// endpoint is already cached or already being probed.
    ///
    /// The registry lock and the cache lock are never held together. A
    /// successful owner stores the catalog and then drops its guard; a waiter
    /// that nested those locks in the opposite order would deadlock that drop.
    fn claim_probe(&self, endpoint: &ProviderEndpoint, since: Option<Instant>) -> Claimed {
        if let Some(entries) = self.cached_since(endpoint, since) {
            return Claimed::Cached(entries);
        }
        let lease = match self.in_flight.claim(endpoint) {
            SlotClaim::Owner(lease) => lease,
            SlotClaim::Wait(finished) => return Claimed::InFlight(finished),
            // Keep the legacy overflow policy: probe without a registration.
            SlotClaim::Full => return Claimed::Probe { lease: None },
        };
        // The owner may have published between the first cache check and this
        // registration. Recheck after releasing the registry so the two locks
        // never nest; if the catalog is there, drop the unused registration
        // and serve it.
        if let Some(entries) = self.cached_since(endpoint, since) {
            return Claimed::Cached(entries);
        }
        Claimed::Probe { lease: Some(lease) }
    }

    /// Reuse only the limits reported for this endpoint, credential and model.
    /// Turn preparation never probes the network. The picker TTL governs
    /// listing freshness, not the lifetime of the last successful limits.
    pub(crate) fn cached_model_limits(
        &self,
        endpoint: &ProviderEndpoint,
        model_id: &str,
    ) -> Option<ModelLimits> {
        let cache = self
            .cache
            .lock()
            .expect("model catalog cache lock poisoned");
        cache
            .as_ref()
            .filter(|cached| cached.endpoint == *endpoint)
            .and_then(|cached| cached.entries.iter().find(|entry| entry.id == model_id))
            .map(ModelEntry::limits)
            .filter(|limits| *limits != ModelLimits::default())
    }

    /// Build the `models` RPC result. `known` is the session/default
    /// fallback list.
    pub(crate) async fn models_result(&self, config: &DaemonConfig, known: Vec<String>) -> Value {
        self.resolve_models(config, &known, false, || merge_model_results(&[], &known))
            .await
    }

    /// A successful default picker lists only advertised models and the
    /// explicitly configured choice. Consult cross-provider session history
    /// only when no catalog is available.
    pub(crate) async fn picker_models(
        &self,
        config: &DaemonConfig,
        configured: Option<String>,
        manual_reload: bool,
        history: impl FnOnce() -> Vec<String>,
    ) -> Value {
        self.resolve_models(config, configured.as_slice(), manual_reload, || {
            if manual_reload {
                Vec::new()
            } else {
                merge_model_results(&[], &history())
            }
        })
        .await
    }

    async fn resolve_models(
        &self,
        config: &DaemonConfig,
        extras: &[String],
        manual_reload: bool,
        fallback: impl FnOnce() -> Vec<Value>,
    ) -> Value {
        if let Some(route) = config.first_party_route() {
            if let Some(id) = route.model() {
                return json!({"models":[{"id":id}],"source":"session_metadata","network_probed":false});
            }
            let endpoint = self.resolve_endpoint(config);
            let response = match route.build_client() {
                Ok(client) => client.list_native_models().await,
                Err(error) => Err(error),
            };
            let denied = response
                .as_ref()
                .is_err_and(|e| matches!(e.http_status(), Some(401 | 403)));
            let (probed, detail) = match response {
                Ok(rows) if !rows.is_empty() => {
                    let mut entries = Vec::with_capacity(rows.len());
                    let mut labels = Vec::with_capacity(rows.len());
                    let mut models = Vec::with_capacity(rows.len());
                    let mut facts = BTreeMap::new();
                    for row in rows {
                        if let Some(thinking) = row.capabilities.get("thinking") {
                            facts.insert(row.id.clone(), json!({"reasoning":thinking}));
                        }
                        let entry = ModelEntry {
                            id: row.id,
                            context_length: None,
                            max_input_tokens: row.max_input_tokens.filter(|n| *n > 0),
                            max_output_tokens: row.max_output_tokens.filter(|n| *n > 0),
                        };
                        let mut model = picker_model(&entry);
                        model["label"] = json!(row.label);
                        labels.push(row.label);
                        entries.push(entry);
                        models.push(model);
                    }
                    // This dedicated route is immutable for the daemon lifetime.
                    if !self.publish(endpoint, entries, labels, facts, Instant::now()) {
                        return account_changed(true);
                    }
                    return json!({"models":models,"source":"provider","network_probed":true});
                }
                Ok(_) => (true, EMPTY_CATALOG_DETAIL.to_owned()),
                Err(error) => (
                    !matches!(error, ProviderError::Configuration(_)),
                    catalog_failure_detail(&error),
                ),
            };
            let mut result = json!({"models":[],"source":"session_metadata","network_probed":probed,"detail":detail});
            if manual_reload && !denied {
                self.restore_previous(&endpoint, &[], &mut result);
            }
            return result;
        }
        let endpoint = self.resolve_endpoint(config);
        if endpoint.base_url.is_empty() {
            return json!({
                "models": fallback(),
                "source": "session_metadata",
                "network_probed": false,
            });
        }
        // Deterministic misconfiguration must fail like the chat path, before
        // any request is built. Without this, a credentialed URL that chat
        // refuses is still dialed here and reported as an opaque transport
        // fault.
        if let Err(error) = validate_endpoint(&endpoint.base_url, &endpoint.api_key) {
            return json!({
                "models": fallback(),
                "source": "session_metadata",
                "network_probed": false,
                "detail": catalog_failure_detail(&error),
            });
        }
        // A click can share a concurrent probe, but cannot be satisfied by
        // the catalog already on screen. Keep it intact for automatic reads.
        let since = manual_reload.then(Instant::now);
        self.probe_models(config, &endpoint, extras, since, fallback)
            .await
    }

    fn restore_previous(&self, endpoint: &ProviderEndpoint, extras: &[String], result: &mut Value) {
        let cache = self
            .cache
            .lock()
            .expect("model catalog cache lock poisoned");
        let Some(previous) = cache.as_ref().filter(|c| c.endpoint == *endpoint) else {
            return;
        };
        let mut models = merge_model_results(&previous.entries, extras);
        for (model, label) in models.iter_mut().zip(&previous.native_labels) {
            model["label"] = json!(label);
        }
        result["models"] = Value::Array(models);
        result["source"] = json!("provider");
        result["cached"] = json!(true);
        result["stale"] = json!(true);
    }

    async fn probe_models(
        &self,
        config: &DaemonConfig,
        endpoint: &ProviderEndpoint,
        extras: &[String],
        since: Option<Instant>,
        fallback: impl FnOnce() -> Vec<Value>,
    ) -> Value {
        // Keep the typed HTTP status until the fallback decision. The public
        // detail is sanitized for display and cannot establish authorization.
        let failed = |network_probed: bool, detail: &str, status: Option<u16>| {
            let denied = matches!(status, Some(401 | 403));
            let mut result = json!({
                "models": if denied { Vec::new() } else { fallback() },
                "source": "session_metadata",
                "network_probed": network_probed,
                "detail": detail,
            });
            if denied {
                // Still holding the probe lease for this endpoint. A later
                // successful probe will replace the entire cache entry.
                let mut cache = self
                    .cache
                    .lock()
                    .expect("model catalog cache lock poisoned");
                if let Some(previous) = cache.as_mut().filter(|c| c.endpoint == *endpoint) {
                    previous.access_denied = true;
                }
            } else if since.is_some() {
                if self.resolve_endpoint(config) != *endpoint {
                    return account_changed(network_probed);
                }
                self.restore_previous(endpoint, extras, &mut result);
            }
            result
        };
        // Cold miss. Concurrent calls for this exact endpoint are coalesced
        // onto one probe: the waiters recheck the exact-endpoint cache instead
        // of dialing the provider again. The wait and probe share the provider
        // catalog deadline; a waiter never adds another full retry after that
        // budget is consumed.
        let deadline = tokio::time::Instant::now() + MODEL_CATALOG_TIMEOUT;
        // The guard lives for the whole probe: releasing it — here, or because
        // this future was cancelled mid-request — frees the endpoint slot and
        // wakes every waiter at once.
        let start = self
            .start_probe_since(endpoint, deadline, since, || {
                self.resolve_endpoint(config) == *endpoint
            })
            .await;
        let _lease = match start {
            ProbeStart::Cached(entries) => return cached_catalog_result(&entries, extras),
            ProbeStart::Probe { lease } => lease,
            ProbeStart::EndpointChanged => return account_changed(false),
            ProbeStart::Exhausted => {
                return failed(false, "provider catalog request timed out", None);
            }
        };
        let client = ProviderClient::new(&endpoint.base_url, &endpoint.api_key);
        let response = tokio::time::timeout_at(deadline, client.list_models_with_facts()).await;
        let checked_at = Instant::now();
        if self.resolve_endpoint(config) != *endpoint {
            return account_changed(true);
        }
        match response {
            Ok(Ok(listed)) => {
                let entries = listed.entries;
                // A provider that answered but listed no usable model is not a
                // successful catalog. It is also not cached, so the next
                // request probes again.
                if entries.is_empty() {
                    return failed(true, EMPTY_CATALOG_DETAIL, None);
                }
                let models = merge_model_results(&entries, extras);
                // Publish before the guard drops: a waiter that wakes must
                // find the exact-endpoint cache entry.
                if !self.publish(
                    endpoint.clone(),
                    entries,
                    Vec::new(),
                    listed.facts,
                    checked_at,
                ) {
                    return account_changed(true);
                }
                json!({
                    "models": models,
                    "source": "provider",
                    "network_probed": true,
                })
            }
            Ok(Err(error)) => {
                let network_probed = !matches!(error, ProviderError::Configuration(_));
                failed(
                    network_probed,
                    &catalog_failure_detail(&error),
                    error.http_status(),
                )
            }
            Err(_) => failed(true, "provider catalog request timed out", None),
        }
    }
}

fn account_changed(probed: bool) -> Value {
    json!({"models":[],"source":"session_metadata","network_probed":probed,
           "detail":"Account changed. Load models again."})
}

/// `models` RPC payload for a catalog served from the success cache.
///
/// No request was made for this call, so it is not reported as probed:
/// `network_probed` describes this call's own network activity, and `cached`
/// says where the data came from.
fn cached_catalog_result(entries: &[ModelEntry], known: &[String]) -> Value {
    json!({
        "models": merge_model_results(entries, known),
        "source": "provider",
        "network_probed": false,
        "cached": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn endpoint(base_url: &str, api_key: &str) -> ProviderEndpoint {
        ProviderEndpoint {
            base_url: base_url.into(),
            api_key: api_key.into(),
        }
    }

    fn entry(id: &str) -> ModelEntry {
        ModelEntry {
            id: id.into(),
            context_length: None,
            max_input_tokens: None,
            max_output_tokens: None,
        }
    }

    #[test]
    fn launcher_facts_follow_the_exact_endpoint_and_access_decision() {
        let catalog = ModelCatalog::default();
        let first = endpoint("http://provider.invalid", "synthetic");
        let facts = BTreeMap::from([("shared".to_owned(), json!({"audio":true}))]);
        assert!(catalog.publish(
            first.clone(),
            vec![entry("shared")],
            Vec::new(),
            facts,
            Instant::now()
        ));
        assert_eq!(
            catalog.reported_facts(&first, "shared"),
            Some(json!({"audio":true}))
        );
        assert!(catalog.reported_facts(&first, "other").is_none());
        let next = endpoint("http://provider.invalid", "another");
        assert!(catalog.reported_facts(&next, "shared").is_none());
        catalog
            .cache
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .access_denied = true;
        assert!(catalog.reported_facts(&first, "shared").is_none());
    }

    /// A successful catalog older than the TTL must not be served: the daemon
    /// probes again instead of showing a stale model list past the window.
    #[test]
    fn cache_entry_at_or_past_the_ttl_is_not_served() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key");
        let stale_at = Instant::now()
            .checked_sub(MODEL_CATALOG_CACHE_TTL)
            .expect("a TTL-old instant exists");
        *catalog.cache.lock().unwrap() = Some(CachedCatalog {
            endpoint: resolved.clone(),
            fetched_at: stale_at,
            access_denied: false,
            entries: vec![entry("stale-model")],
            native_labels: Vec::new(),
            facts: BTreeMap::new(),
        });
        assert!(
            catalog.cached(&resolved).is_none(),
            "an entry at the TTL boundary must be treated as expired"
        );
    }

    /// A freshly stored catalog within the TTL is served as-is.
    #[test]
    fn cache_entry_within_the_ttl_is_served() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key");
        catalog.store(resolved.clone(), vec![entry("fresh-model")]);
        let served = catalog.cached(&resolved).expect("a fresh entry is served");
        assert_eq!(served, vec![entry("fresh-model")]);
    }

    #[test]
    fn late_catalog_probe_cannot_publish_across_a_concurrent_settings_check() {
        let catalog = ModelCatalog::test_daemon();
        let old = endpoint("http://provider.invalid", "old-key");
        let current = endpoint(&old.base_url, "current-key");
        let checking_old = Instant::now();
        catalog.store(current.clone(), vec![entry("current-model")]);
        assert!(!catalog.publish(
            old,
            vec![entry("old-model")],
            Vec::new(),
            BTreeMap::new(),
            checking_old
        ));
        assert_eq!(catalog.cached(&current), Some(vec![entry("current-model")]));
    }

    #[tokio::test]
    async fn default_picker_without_a_configured_model_never_adds_an_implicit_choice() {
        let root = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(root.path());
        config.provider_base_url = "https://fixture.invalid".into();
        let catalog = ModelCatalog::test_daemon();
        catalog.store(catalog.resolve_endpoint(&config), vec![entry("listed")]);
        let result = catalog
            .picker_models(&config, None, false, || panic!("unexpected history scan"))
            .await;
        assert_eq!(result["models"], json!([{"id":"listed"}]));
        assert_eq!(result["cached"], true);
    }

    /// The cache key is the exact endpoint: a different API key or base URL
    /// must never reuse another endpoint's catalog (credentials are part of
    /// the identity of a successful probe).
    #[test]
    fn cache_is_never_shared_across_endpoints() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key-a");
        catalog.store(resolved.clone(), vec![entry("model-a")]);
        assert!(catalog.cached(&resolved).is_some());
        assert!(
            catalog
                .cached(&endpoint("http://provider.invalid", "key-b"))
                .is_none(),
            "a differing API key must miss the cache"
        );
        assert!(
            catalog
                .cached(&endpoint("http://other.invalid", "key-a"))
                .is_none(),
            "a differing base URL must miss the cache"
        );
    }

    /// An empty provider catalog is not an error: the result is exactly the
    /// known session/default models, deduplicated and bounded.
    #[test]
    fn empty_provider_catalog_yields_only_known_models() {
        let known = vec![
            "known-b".to_owned(),
            "known-a".to_owned(),
            "known-a".to_owned(),
        ];
        let merged = merge_model_results(&[], &known);
        assert_eq!(
            merged,
            vec![json!({"id": "known-b"}), json!({"id": "known-a"})]
        );
    }

    #[test]
    fn merge_skips_empty_and_unsafe_provider_and_known_ids() {
        let provider = vec![
            entry(""),
            entry(" padded "),
            entry("line\nbreak"),
            entry("ok"),
        ];
        let known = vec!["".to_owned(), " default ".to_owned(), "known".to_owned()];
        assert_eq!(
            merge_model_results(&provider, &known),
            vec![json!({"id": "ok"}), json!({"id": "known"})]
        );
    }

    /// The merged catalog is bounded to the capacity the terminal client
    /// keeps. A longer list would be published as complete and then silently
    /// truncated by the client, so the daemon would claim more than the
    /// client can show.
    #[test]
    fn merged_catalog_is_bounded_to_the_client_capacity() {
        // The bound is a client contract, not a local preference: the
        // terminal client keeps at most 512 catalog entries.
        assert_eq!(MAX_MODELS_RESULT, 512);
        let provider: Vec<ModelEntry> = (0..MAX_MODELS_RESULT + 88)
            .map(|index| entry(&format!("model-{index:04}")))
            .collect();
        let known = vec!["default-model".to_owned()];
        let merged = merge_model_results(&provider, &known);
        assert_eq!(merged.len(), MAX_MODELS_RESULT);
        assert_eq!(merged[0], json!({"id": "model-0000"}));
        // The bound is reached before the known fallback list is appended.
        assert!(!merged.iter().any(|model| model["id"] == "default-model"));
    }

    #[test]
    fn failure_details_never_echo_arbitrary_configuration_text_or_secrets() {
        let detail = catalog_failure_detail(&ProviderError::Configuration(
            "KEPIK_BASE_URL=https://secret.invalid?token=sk-12345678901234567890".into(),
        ));
        assert_eq!(
            detail,
            "provider configuration error: provider settings are invalid"
        );
        assert!(!detail.contains("secret.invalid"));
        assert!(!detail.contains("sk-12345678901234567890"));

        let actionable = catalog_failure_detail(&ProviderError::Configuration(
            "KEPIK_BASE_URL must not embed credentials (user:password); set KEPIK_API_KEY instead"
                .into(),
        ));
        assert_eq!(
            actionable,
            "provider configuration error: KEPIK_BASE_URL must not embed credentials; set KEPIK_API_KEY instead"
        );
    }

    /// Failure details are bounded and never echo the response body or URL.
    #[test]
    fn failure_details_are_bounded_and_sanitized() {
        let http = catalog_failure_detail(&ProviderError::Http {
            retry_after: None,
            status: 503,
            body: "leaky body sk-secret".into(),
        });
        assert_eq!(http, "provider catalog request failed: HTTP 503");
        assert!(!http.contains("sk-secret"));

        let long_reason = "x".repeat(MAX_DETAIL_CHARS * 4);
        let configuration = catalog_failure_detail(&ProviderError::Configuration(long_reason));
        assert!(configuration.chars().count() <= MAX_DETAIL_CHARS);

        assert_eq!(
            catalog_failure_detail(&ProviderError::Protocol("bad".into())),
            "provider catalog response was invalid"
        );
    }

    /// A cache hit is reported without claiming a probe: no request was made
    /// for the call, so `network_probed` stays `false` and `cached` says where
    /// the data came from. Coalesced waiters are served through this same
    /// shape, so the two paths cannot drift apart.
    #[test]
    fn cached_catalog_result_reports_no_probe_for_a_cache_hit() {
        let value = cached_catalog_result(&[entry("shared-model")], &["known-model".to_owned()]);
        assert_eq!(value["source"], "provider");
        assert_eq!(value["network_probed"], false);
        assert_eq!(value["cached"], true);
        assert_eq!(
            value["models"],
            json!([{"id": "shared-model"}, {"id": "known-model"}])
        );
    }

    /// A controlled provider fixture that counts the requests it receives and
    /// holds every answer until it is released. It is a loopback listener on
    /// an ephemeral port: no external provider, no credential, no ambient
    /// configuration.
    struct CatalogFixture {
        base_url: String,
        hits: Arc<AtomicUsize>,
        hit_signal: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        task: tokio::task::JoinHandle<()>,
    }

    impl CatalogFixture {
        async fn start(body: String) -> Self {
            Self::responses(vec![("200 OK", body)]).await
        }

        async fn responses(replies: Vec<(&'static str, String)>) -> Self {
            let last = replies.last().unwrap().clone();
            let mut replies = replies.into_iter();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("the fixture binds an ephemeral loopback port");
            let address = listener
                .local_addr()
                .expect("the fixture has a local address");
            let hits = Arc::new(AtomicUsize::new(0));
            let hit_signal = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let task = {
                let hits = hits.clone();
                let hit_signal = hit_signal.clone();
                let release = release.clone();
                tokio::spawn(async move {
                    loop {
                        let Ok((mut socket, _)) = listener.accept().await else {
                            return;
                        };
                        let hits = hits.clone();
                        let hit_signal = hit_signal.clone();
                        let release = release.clone();
                        let (status, body) = replies.next().unwrap_or_else(|| last.clone());
                        tokio::spawn(async move {
                            let mut request = Vec::new();
                            let mut chunk = [0_u8; 1024];
                            loop {
                                let Ok(read) = socket.read(&mut chunk).await else {
                                    return;
                                };
                                if read == 0 {
                                    return;
                                }
                                request.extend_from_slice(&chunk[..read]);
                                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                            // Register before announcing the hit so release
                            // cannot be lost between the assertion and await.
                            let released = release.notified();
                            tokio::pin!(released);
                            released.as_mut().enable();
                            hits.fetch_add(1, Ordering::SeqCst);
                            hit_signal.notify_waiters();
                            // Hold the answer so every concurrent caller is
                            // still waiting when the first probe is in flight.
                            released.await;
                            let header = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = socket.write_all(header.as_bytes()).await;
                            let _ = socket.write_all(body.as_bytes()).await;
                            let _ = socket.shutdown().await;
                        });
                    }
                })
            };
            Self {
                base_url: format!("http://{address}/v1"),
                hits,
                hit_signal,
                release,
                task,
            }
        }
    }

    impl Drop for CatalogFixture {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    #[tokio::test]
    async fn catalog_limits_keep_the_input_alias_out_of_cached_context() {
        let fixture = CatalogFixture::start(
            json!({"data":[
                {"id":"both","context_length":8192,"max_input_tokens":4096,"max_output_tokens":768},
                {"id":"input","limit":{"input":2048}},
                {"id":"unknown","context_length":0,"max_input_tokens":-1}
            ]})
            .to_string(),
        )
        .await;
        let home = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(home.path());
        config.provider_base_url = fixture.base_url.clone();
        config.provider_api_key = "fixture-key".into();
        let catalog = ModelCatalog::test_daemon();
        let resolved = catalog.resolve_endpoint(&config);
        fixture.release.notify_one();
        let fresh = catalog.models_result(&config, vec![]).await;
        let cached = catalog.models_result(&config, vec![]).await;
        assert_eq!(cached["cached"], true);
        assert_eq!(fresh["models"], cached["models"]);
        assert_eq!(
            fresh["models"],
            json!([
                {"id":"both","context_length":8192,"max_input_tokens":4096,"max_output_tokens":768},
                {"id":"input","context_length":2048,"max_input_tokens":2048},
                {"id":"unknown"}
            ])
        );
        catalog.cache.lock().unwrap().as_mut().unwrap().fetched_at =
            Instant::now().checked_sub(MODEL_CATALOG_CACHE_TTL).unwrap();
        assert!(catalog.cached(&resolved).is_none());
        let limits = |id| catalog.cached_model_limits(&resolved, id);
        let both = limits("both").unwrap();
        assert_eq!(both.context_length, Some(8192));
        assert_eq!(both.max_input_tokens, Some(4096));
        assert_eq!(both.max_output_tokens, Some(768));
        assert_eq!(both.window(), Some(4096));
        assert_eq!(
            limits("input"),
            Some(ModelLimits {
                max_input_tokens: Some(2048),
                ..Default::default()
            })
        );
        assert_eq!(limits("unknown"), None);
        assert_eq!(fixture.hits.load(Ordering::SeqCst), 1);
    }

    fn native_config(home: &Path, fixture: &CatalogFixture, pin: Option<&str>) -> DaemonConfig {
        native_config_with_key(home, fixture, pin, "fixture-key")
    }

    fn native_config_with_key(
        home: &Path,
        fixture: &CatalogFixture,
        pin: Option<&str>,
        api_key: &str,
    ) -> DaemonConfig {
        let route = crate::provider_routes::resolve_first_party_route(&|key| match key {
            "KEPIK_PROVIDER" => Some("google".into()),
            "GEMINI_API_KEY" => Some(api_key.into()),
            "KEPIK_GEMINI_BASE_URL" => Some(fixture.base_url.strip_suffix("/v1").unwrap().into()),
            "KEPIK_MODEL" => pin.map(str::to_owned),
            _ => None,
        })
        .unwrap()
        .unwrap();
        let mut config = DaemonConfig::loopback(home);
        config.set_first_party_route(route);
        config
    }

    #[tokio::test]
    async fn native_catalog_limits_replace_previous_metadata_for_only_the_exact_account() {
        let fixture = CatalogFixture::start(
            json!({"models":[
                {"name":"models/gemini-A","displayName":"Preview","inputTokenLimit":8192,"thinking":true},
                {"name":"models/output","outputTokenLimit":256,"thinking":false},
                {"name":"models/unknown","inputTokenLimit":0,"outputTokenLimit":0}
            ]})
            .to_string(),
        )
        .await;
        let home = tempfile::tempdir().unwrap();
        let config = native_config(home.path(), &fixture, None);
        let catalog = ModelCatalog::test_daemon();
        let resolved = catalog.resolve_endpoint(&config);
        let old = |id| ModelEntry {
            context_length: Some(1024),
            max_output_tokens: Some(128),
            ..entry(id)
        };
        catalog.store(resolved.clone(), vec![old("gemini-A"), old("removed")]);
        fixture.release.notify_one();
        let result = catalog
            .picker_models(&config, None, true, || panic!("history scan"))
            .await;
        assert_eq!(
            result["models"],
            json!([
                {"id":"gemini-A","label":"Preview","context_length":8192,"max_input_tokens":8192},
                {"id":"output","label":null,"max_output_tokens":256},
                {"id":"unknown","label":null}
            ])
        );
        assert_eq!(
            catalog.reported_facts(&resolved, "gemini-A"),
            Some(json!({"reasoning":true}))
        );
        assert_eq!(
            catalog.reported_facts(&resolved, "output"),
            Some(json!({"reasoning":false}))
        );
        assert_eq!(catalog.reported_facts(&resolved, "unknown"), None);
        let limits = |id| catalog.cached_model_limits(&resolved, id);
        assert_eq!(
            limits("gemini-A"),
            Some(ModelLimits {
                max_input_tokens: Some(8192),
                ..Default::default()
            })
        );
        assert_eq!(
            limits("output"),
            Some(ModelLimits {
                max_output_tokens: Some(256),
                ..Default::default()
            })
        );
        for id in ["removed", "unknown", "gemini-a", "models/gemini-A"] {
            assert_eq!(limits(id), None);
        }
        for other in [
            endpoint(&resolved.base_url, "another-key"),
            endpoint("https://other.invalid", &resolved.api_key),
        ] {
            assert_eq!(catalog.cached_model_limits(&other, "gemini-A"), None);
        }
    }

    #[tokio::test]
    async fn native_catalog_limits_survive_a_failed_probe_and_a_pin_never_probes() {
        let fixture = CatalogFixture::start(json!({"models":[{}]}).to_string()).await;
        let home = tempfile::tempdir().unwrap();
        let catalog = ModelCatalog::test_daemon();
        let pinned = native_config(home.path(), &fixture, Some("gemini-A"));
        let result = catalog.models_result(&pinned, vec![]).await;
        assert_eq!(result["models"], json!([{"id":"gemini-A"}]));
        assert_eq!(result["network_probed"], false);
        assert_eq!(fixture.hits.load(Ordering::SeqCst), 0);

        let config = native_config(home.path(), &fixture, None);
        let resolved = catalog.resolve_endpoint(&config);
        let previous = ModelEntry {
            max_input_tokens: Some(1024),
            ..entry("gemini-A")
        };
        let expected = previous.limits();
        catalog.store(resolved.clone(), vec![previous]);
        fixture.release.notify_one();
        let failed = catalog.models_result(&config, vec![]).await;
        assert_eq!(failed["models"], json!([]));
        assert_eq!(failed["source"], "session_metadata");
        assert_eq!(failed["network_probed"], true);
        assert_eq!(
            catalog.cached_model_limits(&resolved, "gemini-A"),
            Some(expected)
        );
    }

    #[tokio::test]
    async fn native_picker_reload_retains_labels_and_limits_only_for_the_same_account() {
        let fixture = CatalogFixture::responses(vec![
            (
                "200 OK",
                json!({"models":[{"name":"models/gemini-A","displayName":"Preview",
                                 "inputTokenLimit":8192}]})
                .to_string(),
            ),
            ("200 OK", json!({"models":[]}).to_string()),
            ("503 Offline", "private vendor diagnostic".into()),
            ("401 Unauthorized", "private vendor diagnostic".into()),
            ("503 Offline", "private vendor diagnostic".into()),
        ])
        .await;
        let home = tempfile::tempdir().unwrap();
        let catalog = ModelCatalog::test_daemon();
        let config = native_config(home.path(), &fixture, None);
        let endpoint = catalog.resolve_endpoint(&config);
        fixture.release.notify_one();
        let fresh = catalog.models_result(&config, vec![]).await;
        assert_eq!(fresh["models"][0]["label"], "Preview");
        let fetched_at = || catalog.cache.lock().unwrap().as_ref().unwrap().fetched_at;
        let original = fetched_at();
        for detail in [
            EMPTY_CATALOG_DETAIL,
            "provider catalog request failed: HTTP 503",
        ] {
            fixture.release.notify_one();
            let failed = catalog
                .picker_models(&config, Some("unrelated".into()), true, || {
                    panic!("history scan")
                })
                .await;
            assert_eq!(failed["models"], fresh["models"]);
            assert_eq!(failed["network_probed"], true);
            assert_eq!(failed["cached"], true);
            assert_eq!(failed["stale"], true);
            assert_eq!(failed["detail"], detail);
            assert_eq!(fetched_at(), original);
            assert_eq!(
                catalog
                    .cached_model_limits(&endpoint, "gemini-A")
                    .unwrap()
                    .max_input_tokens,
                Some(8192)
            );
        }
        fixture.release.notify_one();
        let denied = catalog
            .picker_models(&config, None, true, || panic!("history scan"))
            .await;
        assert_eq!(denied["models"], json!([]));
        assert_ne!(denied["stale"], true);
        assert_eq!(
            denied["detail"],
            "provider catalog request failed: HTTP 401"
        );
        let other = CatalogFixture::responses(vec![("503 Offline", String::new())]).await;
        for (server, key) in [(&fixture, "rotated-key"), (&other, "fixture-key")] {
            let changed = native_config_with_key(home.path(), server, None, key);
            server.release.notify_one();
            let result = catalog
                .picker_models(&changed, None, true, || panic!("history scan"))
                .await;
            assert_eq!(result["models"], json!([]));
            assert_ne!(result["stale"], true);
            assert_eq!(
                result["detail"],
                "provider catalog request failed: HTTP 503"
            );
            assert!(!result.to_string().contains("private vendor diagnostic"));
        }
    }

    #[tokio::test]
    async fn late_catalog_probes_cannot_displace_the_current_endpoint_or_retry_old_credentials() {
        for reload in [false, true] {
            let first = CatalogFixture::start(
                json!({"data":[{"id":"private-A"},{"id":"shared","context_length":131072}]})
                    .to_string(),
            )
            .await;
            let second = CatalogFixture::start(
                json!({"data":[{"id":"shared","context_length":8192}]}).to_string(),
            )
            .await;
            let home = tempfile::tempdir().unwrap();
            let mut config = DaemonConfig::loopback(home.path());
            config.provider_base_url = first.base_url.clone();
            config.provider_api_key = "fixture-key".into();
            let catalog = ModelCatalog::test_daemon();
            let original = catalog.resolve_endpoint(&config);
            let read =
                |manual| catalog.picker_models(&config, None, manual, || panic!("history scan"));
            let switch = async {
                while first.hits.load(Ordering::SeqCst) == 0
                    || !catalog.in_flight.has_waiters(&original)
                {
                    tokio::task::yield_now().await;
                }
                std::fs::write(
                    home.path().join("settings.json"),
                    json!({"KEPIK_BASE_URL":second.base_url}).to_string(),
                )
                .unwrap();
                second.release.notify_one();
                let current = read(false).await;
                assert_eq!(current["models"][0]["context_length"], 8192);
                first.release.notify_waiters();
                first.release.notify_one();
            };
            let (owner, waiter, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(biased; read(reload), read(reload), switch)
            })
            .await
            .expect("both old requests must complete when the old probe finishes");
            for (result, probed) in [(owner, true), (waiter, false)] {
                assert_eq!(result["models"], json!([]));
                assert_eq!(result["network_probed"], probed);
                assert_eq!(result["detail"], "Account changed. Load models again.");
                assert!(!result.to_string().contains("private-A"));
            }
            let current = catalog.resolve_endpoint(&config);
            assert_eq!(catalog.cached_model_limits(&original, "shared"), None);
            assert_eq!(
                catalog
                    .cached_model_limits(&current, "shared")
                    .unwrap()
                    .context_length,
                Some(8192)
            );
            assert_eq!(read(false).await["cached"], true);
            assert_eq!(first.hits.load(Ordering::SeqCst), 1);
            assert_eq!(second.hits.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn late_catalog_probe_discards_results_after_key_rotation_at_the_same_url() {
        let fixture = CatalogFixture::start(json!({"data":[{"id":"private-A"}]}).to_string()).await;
        let home = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(home.path());
        config.provider_base_url = fixture.base_url.clone();
        config.provider_api_key = "first-key".into();
        let catalog = ModelCatalog::test_daemon();
        let rotate = async {
            while fixture.hits.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            std::fs::write(
                home.path().join("settings.json"),
                json!({"KEPIK_API_KEY":"second-key"}).to_string(),
            )
            .unwrap();
            fixture.release.notify_one();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(catalog.models_result(&config, vec![]), rotate)
        })
        .await
        .unwrap();
        assert_eq!(result["models"], json!([]));
        assert_eq!(result["detail"], "Account changed. Load models again.");
        assert!(catalog.cache.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn picker_reload_bypasses_the_ttl_and_coalesces_concurrent_clicks() {
        let fixture = CatalogFixture::start(
            json!({"data":[{"id":"updated","context_length":8192}]}).to_string(),
        )
        .await;
        let home = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(home.path());
        config.provider_base_url = fixture.base_url.clone();
        config.provider_api_key = "fixture-key".into();
        let catalog = ModelCatalog::test_daemon();
        let endpoint = catalog.resolve_endpoint(&config);
        catalog.store(endpoint.clone(), vec![entry("previous")]);
        let read = |reload| catalog.picker_models(&config, None, reload, || panic!("history scan"));
        assert_eq!(read(false).await["models"][0]["id"], "previous");
        let release = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.hits.load(Ordering::SeqCst) == 0
                    || !catalog.in_flight.has_waiters(&endpoint)
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("reload must join the in-flight provider probe");
            fixture.release.notify_waiters();
        };
        let (first, second, ()) = tokio::join!(read(true), read(true), release);
        for result in [first, second, read(false).await] {
            assert_eq!(result["models"][0]["id"], "updated");
        }
        assert_eq!(fixture.hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            catalog.cached_model_limits(&endpoint, "updated"),
            Some(ModelLimits {
                context_length: Some(8192),
                ..Default::default()
            })
        );
    }

    #[tokio::test]
    async fn compatible_picker_reload_never_reuses_models_for_rejected_credentials() {
        let fixture = CatalogFixture::responses(vec![
            ("503 Offline", String::new()),
            ("401 Unauthorized", "private vendor diagnostic".into()),
            ("403 Forbidden", "private vendor diagnostic".into()),
            ("503 Offline", String::new()),
            ("200 OK", json!({"data":[{"id":"updated"}]}).to_string()),
        ])
        .await;
        let home = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(home.path());
        config.provider_base_url = fixture.base_url.clone();
        config.provider_api_key = "fixture-key".into();
        let catalog = ModelCatalog::test_daemon();
        let endpoint = catalog.resolve_endpoint(&config);
        let mut previous = entry("previous");
        previous.context_length = Some(8192);
        catalog.store(endpoint.clone(), vec![previous]);
        let original = Instant::now() - MODEL_CATALOG_CACHE_TTL / 2;
        catalog.cache.lock().unwrap().as_mut().unwrap().fetched_at = original;
        let read = |manual_reload| {
            fixture.release.notify_one();
            catalog.picker_models(&config, Some("configured".into()), manual_reload, || {
                panic!("history scan")
            })
        };
        let stale = read(true).await;
        assert_eq!(stale["stale"], true);
        assert_eq!(stale["models"][0]["id"], "previous");
        assert!(catalog.cached(&endpoint).is_some());
        for (status, manual_reload) in [(401, true), (403, false)] {
            let denied = read(manual_reload).await;
            assert_eq!(denied["models"], json!([]));
            assert_ne!(denied["cached"], true);
            assert_ne!(denied["stale"], true);
            assert_eq!(denied["network_probed"], true);
            assert_eq!(
                denied["detail"],
                format!("provider catalog request failed: HTTP {status}")
            );
            assert!(!denied.to_string().contains("private vendor diagnostic"));
            assert_eq!(
                catalog.cache.lock().unwrap().as_ref().unwrap().fetched_at,
                original
            );
            assert!(catalog.cached(&endpoint).is_none());
            assert_eq!(
                catalog
                    .cached_model_limits(&endpoint, "previous")
                    .unwrap()
                    .context_length,
                Some(8192)
            );
        }
        let outage = read(true).await;
        assert_eq!(outage["stale"], true);
        assert_eq!(outage["models"], stale["models"]);
        assert!(catalog.cached(&endpoint).is_none());
        let fresh = read(false).await;
        assert_eq!(fresh["models"][0]["id"], "updated");
        assert_ne!(fresh["stale"], true);
        assert_eq!(catalog.cached(&endpoint).unwrap()[0].id, "updated");
    }

    #[tokio::test]
    async fn picker_reload_on_failure_never_shares_cached_models_across_keys() {
        let fixture = CatalogFixture::start(json!({"data":[]}).to_string()).await;
        let home = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(home.path());
        config.provider_base_url = fixture.base_url.clone();
        config.provider_api_key = "fixture-key".into();
        let catalog = ModelCatalog::test_daemon();
        catalog.store(catalog.resolve_endpoint(&config), vec![entry("previous")]);
        for changed in [false, true] {
            if changed {
                config.provider_api_key = "other-fixture".into();
            }
            fixture.release.notify_one();
            let result = catalog
                .picker_models(&config, None, true, || panic!("history scan"))
                .await;
            assert_eq!(result["network_probed"], true);
            if changed {
                assert_eq!(result["models"], json!([]));
                assert_ne!(result["stale"], true);
            } else {
                assert_eq!(result["models"][0]["id"], "previous");
                assert_eq!(result["stale"], true);
            }
        }
    }

    /// The end-to-end proof: concurrent cold `models` calls for one exact
    /// endpoint produce a single provider fetch, and every caller is served
    /// the same catalog.
    ///
    /// The fixture counts the requests it receives and holds each answer until
    /// it is released, so the second and later calls are guaranteed to arrive
    /// while the first probe is still in flight. Without coalescing each of
    /// them would dial the provider.
    #[tokio::test]
    async fn concurrent_models_calls_reach_the_provider_once() {
        let body = json!({"data": [{"id": "shared-model"}]}).to_string();
        let fixture = CatalogFixture::start(body).await;
        let home = tempfile::tempdir().expect("a temporary state directory");
        let mut config = DaemonConfig::loopback(home.path());
        config.provider_base_url = fixture.base_url.clone();
        config.provider_api_key = "fixture-key".to_owned();
        // The test-daemon policy reads the explicit config fixture but never
        // the process environment, so a developer shell cannot leak a
        // credential into the fixture. The daemon holds one catalog behind an
        // `Arc`; the callers share that one instance, as the daemon does.
        let catalog = Arc::new(ModelCatalog::test_daemon());

        let callers = 8;
        let mut handles = Vec::with_capacity(callers);
        for _ in 0..callers {
            let catalog = catalog.clone();
            let config = config.clone();
            handles.push(tokio::spawn(async move {
                catalog.models_result(&config, Vec::new()).await
            }));
        }

        // Wait until the first probe is in flight at the fixture.
        tokio::time::timeout(Duration::from_secs(5), async {
            while fixture.hits.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the first probe must reach the fixture");
        fixture.release.notify_waiters();

        let mut probed = 0;
        for handle in handles {
            let result = handle.await.expect("the models call must complete");
            assert_eq!(result["source"], "provider");
            assert_eq!(
                result["models"][0]["id"], "shared-model",
                "every caller must be served the same catalog"
            );
            if result["network_probed"] == json!(true) {
                probed += 1;
            }
        }
        assert_eq!(probed, 1, "exactly one caller may report a network probe");
        assert_eq!(
            fixture.hits.load(Ordering::SeqCst),
            1,
            "the concurrent callers must be coalesced onto one provider fetch"
        );
    }

    /// Cancelling an actual pending local provider request drops the guard,
    /// wakes the waiter, and lets it claim the exact endpoint immediately.
    /// The fixture's hit notifications provide synchronization; no correctness
    /// sleep or external provider is involved.
    #[tokio::test]
    async fn cancelling_a_live_probe_wakes_its_waiter_without_waiting_for_a_ttl() {
        let fixture =
            CatalogFixture::start(json!({"data": [{"id": "recovered"}]}).to_string()).await;
        let home = tempfile::tempdir().expect("a temporary state directory");
        let mut config = DaemonConfig::loopback(home.path());
        config.provider_base_url = fixture.base_url.clone();
        config.provider_api_key = "fixture-key".to_owned();
        let catalog = Arc::new(ModelCatalog::test_daemon());

        let first_hit = fixture.hit_signal.notified();
        tokio::pin!(first_hit);
        first_hit.as_mut().enable();
        let owner = {
            let catalog = catalog.clone();
            let config = config.clone();
            tokio::spawn(async move { catalog.models_result(&config, Vec::new()).await })
        };
        tokio::time::timeout(Duration::from_secs(5), first_hit)
            .await
            .expect("the owner probe must reach the local fixture");
        assert_eq!(fixture.hits.load(Ordering::SeqCst), 1);

        let waiter = {
            let catalog = catalog.clone();
            let config = config.clone();
            tokio::spawn(async move { catalog.models_result(&config, Vec::new()).await })
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let joined = catalog.in_flight.has_waiters(&ProviderEndpoint {
                    base_url: fixture.base_url.clone(),
                    api_key: "fixture-key".to_owned(),
                });
                if joined {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the second call must be waiting on the owner's probe");
        let second_hit = fixture.hit_signal.notified();
        tokio::pin!(second_hit);
        second_hit.as_mut().enable();
        // The owner is cancelled while it awaits the held local reply. Its
        // guard must release before the original 20-second abandonment TTL.
        owner.abort();
        tokio::time::timeout(Duration::from_secs(5), second_hit)
            .await
            .expect("the waiter must probe immediately after cancellation");
        assert_eq!(
            fixture.hits.load(Ordering::SeqCst),
            2,
            "the released waiter must make the replacement probe"
        );

        fixture.release.notify_waiters();
        let result = waiter.await.expect("the released waiter must finish");
        assert_eq!(result["source"], "provider");
        assert_eq!(result["network_probed"], true);
        assert_eq!(result["models"][0]["id"], "recovered");
    }

    /// Poll a future exactly once with a no-op waker: the deterministic way to
    /// observe whether a coalesced waiter is parked without a real runtime
    /// timer or a real network provider.
    fn poll_once<F: std::future::Future>(
        future: std::pin::Pin<&mut F>,
    ) -> std::task::Poll<F::Output> {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        future.poll(&mut context)
    }

    fn expect_pending<F: std::future::Future>(future: std::pin::Pin<&mut F>, why: &str) {
        assert!(
            poll_once(future).is_pending(),
            "{why}: the waiter must park on the in-flight probe"
        );
    }

    fn expect_cached_entries(
        future: std::pin::Pin<&mut impl std::future::Future<Output = ProbeStart>>,
        expected: &[ModelEntry],
        why: &str,
    ) {
        match poll_once(future) {
            std::task::Poll::Ready(ProbeStart::Cached(entries)) => {
                assert_eq!(entries, expected, "{why}");
            }
            _ => panic!("{why}: the waiter must be served from the exact endpoint cache"),
        }
    }

    fn expect_next_prober(
        future: std::pin::Pin<&mut impl std::future::Future<Output = ProbeStart>>,
        why: &str,
    ) {
        match poll_once(future) {
            std::task::Poll::Ready(ProbeStart::Probe { lease }) => {
                assert!(
                    lease.is_some(),
                    "{why}: the released caller must own its probe"
                );
            }
            _ => panic!("{why}: the released caller must become the next prober"),
        }
    }

    /// A waiter whose catalog budget elapses does not start a second probe of
    /// its own. The total cost of a cold miss stays inside one catalog
    /// deadline instead of stacking a long wait plus a full retry.
    ///
    /// The already-expired deadline makes this deterministic without a real
    /// sleep or a timer feature in the test runtime.
    #[tokio::test]
    async fn a_waiter_whose_budget_elapses_does_not_start_a_second_probe() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key");
        let ProbeStart::Probe { lease } = catalog
            .start_probe(
                &resolved,
                tokio::time::Instant::now() + MODEL_CATALOG_TIMEOUT,
            )
            .await
        else {
            panic!("the owner must claim the probe");
        };

        // A waiter whose single catalog budget is already exhausted returns
        // without ever claiming a second probe.
        let mut waiter = Box::pin(catalog.start_probe(&resolved, tokio::time::Instant::now()));
        match poll_once(waiter.as_mut()) {
            std::task::Poll::Ready(ProbeStart::Exhausted) => {}
            _ => panic!("a waiter whose budget elapsed must not probe on its own"),
        }
        assert!(
            catalog.cached(&resolved).is_none(),
            "an exhausted waiter must not have published a catalog"
        );
        assert_eq!(
            catalog.in_flight.len(),
            1,
            "the exhausted waiter must not have claimed a second registration"
        );
        drop(lease);
        let after_release = catalog
            .start_probe(&resolved, tokio::time::Instant::now())
            .await;
        assert!(matches!(after_release, ProbeStart::Exhausted));
        assert_eq!(catalog.in_flight.len(), 0);
    }

    /// Concurrent cold calls for one exact endpoint are coalesced: the first
    /// owns the probe, the rest park on it, and they are served from the
    /// exact-endpoint cache the owner published. No waiter dials the provider.
    #[tokio::test]
    async fn concurrent_cold_misses_coalesce_onto_one_probe() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key");

        // The first caller claims the probe.
        let ProbeStart::Probe { lease } = catalog
            .start_probe(
                &resolved,
                tokio::time::Instant::now() + Duration::from_secs(60),
            )
            .await
        else {
            panic!("the first caller must own the probe");
        };

        // Concurrent callers for the same endpoint must wait, not claim.
        let mut first = Box::pin(catalog.start_probe(
            &resolved,
            tokio::time::Instant::now() + Duration::from_secs(60),
        ));
        let mut second = Box::pin(catalog.start_probe(
            &resolved,
            tokio::time::Instant::now() + Duration::from_secs(60),
        ));
        expect_pending(first.as_mut(), "the first concurrent caller");
        expect_pending(second.as_mut(), "the second concurrent caller");

        // The owner publishes its catalog, then releases the waiters.
        catalog.store(resolved.clone(), vec![entry("shared-model")]);
        drop(lease);

        expect_cached_entries(
            first.as_mut(),
            &[entry("shared-model")],
            "the first concurrent caller",
        );
        expect_cached_entries(
            second.as_mut(),
            &[entry("shared-model")],
            "the second concurrent caller",
        );
    }

    /// Coalescing is keyed by the exact endpoint. A different API key or base
    /// URL never joins another endpoint's in-flight probe; each such caller
    /// claims its own probe instead of waiting on a foreign one.
    #[tokio::test]
    async fn in_flight_probes_are_never_shared_across_endpoints() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key-a");
        let ProbeStart::Probe { lease } = catalog
            .start_probe(
                &resolved,
                tokio::time::Instant::now() + Duration::from_secs(60),
            )
            .await
        else {
            panic!("the first caller must own its probe");
        };

        // A differing API key is a different endpoint identity.
        let other_key_endpoint = endpoint("http://provider.invalid", "key-b");
        let mut other_key = Box::pin(catalog.start_probe(
            &other_key_endpoint,
            tokio::time::Instant::now() + Duration::from_secs(60),
        ));
        match poll_once(other_key.as_mut()) {
            std::task::Poll::Ready(ProbeStart::Probe { lease }) => {
                assert!(lease.is_some(), "a differing API key must own its probe");
            }
            _ => panic!("a differing API key must claim its own probe, not wait for another"),
        }

        // So is a differing base URL with the same key.
        let other_url_endpoint = endpoint("http://other.invalid", "key-a");
        let mut other_url = Box::pin(catalog.start_probe(
            &other_url_endpoint,
            tokio::time::Instant::now() + Duration::from_secs(60),
        ));
        match poll_once(other_url.as_mut()) {
            std::task::Poll::Ready(ProbeStart::Probe { lease }) => {
                assert!(lease.is_some(), "a differing base URL must own its probe");
            }
            _ => panic!("a differing base URL must claim its own probe, not wait for another"),
        }
        drop(lease);
    }

    /// Dropping the owning future drops its RAII guard immediately. A waiter
    /// parked on that exact endpoint is woken without a timer, claims the
    /// released registration, and no abandoned endpoint occupies capacity.
    #[tokio::test]
    async fn cancelled_probe_releases_its_slot_and_wakes_waiters_immediately() {
        let catalog = ModelCatalog::default();
        let cancelled_endpoint = endpoint("http://cancelled.invalid", "key");
        let ProbeStart::Probe { lease } = catalog
            .start_probe(
                &cancelled_endpoint,
                tokio::time::Instant::now() + Duration::from_secs(60),
            )
            .await
        else {
            panic!("the owner must claim the cancelled endpoint");
        };
        assert!(lease.is_some(), "the owner must hold a registry guard");

        let mut waiter = Box::pin(catalog.start_probe(
            &cancelled_endpoint,
            tokio::time::Instant::now() + Duration::from_secs(60),
        ));
        expect_pending(waiter.as_mut(), "a waiter behind the cancelled owner");

        // Fill every other registry slot. This proves that the cancelled
        // endpoint's own slot is the one that becomes reusable.
        let mut occupied = Vec::new();
        for index in 1..MAX_COALESCED_PROBES {
            let occupied_endpoint = endpoint(&format!("http://occupied-{index}.invalid"), "key");
            let ProbeStart::Probe { lease } = catalog
                .start_probe(
                    &occupied_endpoint,
                    tokio::time::Instant::now() + Duration::from_secs(60),
                )
                .await
            else {
                panic!("an independent endpoint must claim its own slot");
            };
            occupied.push(lease.expect("each independent endpoint owns its slot"));
        }
        assert_eq!(catalog.in_flight.len(), MAX_COALESCED_PROBES);

        // This is the cancellation event: the owner's future would drop the
        // same guard while suspended in ProviderClient::list_models.
        drop(lease);
        assert_eq!(
            catalog.in_flight.len(),
            MAX_COALESCED_PROBES - 1,
            "cancellation must free the endpoint slot synchronously"
        );
        let replacement = match poll_once(waiter.as_mut()) {
            std::task::Poll::Ready(ProbeStart::Probe { lease: Some(lease) }) => lease,
            _ => panic!("a waiter released by cancellation must become the next prober"),
        };
        assert_eq!(
            catalog.in_flight.len(),
            MAX_COALESCED_PROBES,
            "the woken waiter must reuse the released capacity"
        );
        drop(replacement);
        drop(occupied);
    }

    /// A failed probe stores nothing (the existing no-cache-on-error rule), so
    /// the waiter it releases finds no catalog and becomes the next prober
    /// rather than being handed a failure it never observed.
    #[tokio::test]
    async fn a_failed_probe_is_never_cached_and_releases_waiters_to_probe_again() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key");
        let ProbeStart::Probe { lease } = catalog
            .start_probe(
                &resolved,
                tokio::time::Instant::now() + Duration::from_secs(60),
            )
            .await
        else {
            panic!("the caller must own its probe");
        };

        let mut waiter = Box::pin(catalog.start_probe(
            &resolved,
            tokio::time::Instant::now() + Duration::from_secs(60),
        ));
        expect_pending(waiter.as_mut(), "a waiter on a probe that later fails");

        // The owner failed: nothing is published, but the waiter is released.
        drop(lease);
        assert!(
            catalog.cached(&resolved).is_none(),
            "a failed probe must never be cached"
        );
        expect_next_prober(waiter.as_mut(), "a waiter released by a failed probe");
    }

    /// A waiter rechecks the cache with the TTL intact: a catalog past its TTL
    /// is never served to it, even when the probe that published it has just
    /// finished.
    #[tokio::test]
    async fn coalesced_waiters_never_serve_a_catalog_past_the_ttl() {
        let catalog = ModelCatalog::default();
        let resolved = endpoint("http://provider.invalid", "key");
        let ProbeStart::Probe { lease } = catalog
            .start_probe(
                &resolved,
                tokio::time::Instant::now() + Duration::from_secs(60),
            )
            .await
        else {
            panic!("the caller must own its probe");
        };

        let mut waiter = Box::pin(catalog.start_probe(
            &resolved,
            tokio::time::Instant::now() + Duration::from_secs(60),
        ));
        expect_pending(
            waiter.as_mut(),
            "a waiter on a probe that publishes a stale catalog",
        );

        let stale_at = Instant::now()
            .checked_sub(MODEL_CATALOG_CACHE_TTL)
            .expect("a TTL-old instant exists");
        *catalog.cache.lock().unwrap() = Some(CachedCatalog {
            endpoint: resolved.clone(),
            fetched_at: stale_at,
            access_denied: false,
            entries: vec![entry("stale-model")],
            native_labels: Vec::new(),
            facts: BTreeMap::new(),
        });
        drop(lease);

        expect_next_prober(
            waiter.as_mut(),
            "a waiter that finds a catalog at the TTL boundary",
        );
    }
}

//! First-party direct provider route resolution and admission.
//!
//! Supports explicit direct routes for:
//! - OpenAI Responses (`https://api.openai.com/v1/responses`, `OPENAI_API_KEY`, optional `KEPIK_OPENAI_BASE_URL`)
//! - Google Gemini (`https://generativelanguage.googleapis.com/v1beta`, `GEMINI_API_KEY` or `GOOGLE_API_KEY`, optional `KEPIK_GEMINI_BASE_URL`)
//! - Anthropic Messages (`https://api.anthropic.com/v1/messages`, `ANTHROPIC_API_KEY`, `anthropic-version: 2023-06-01`, optional `KEPIK_ANTHROPIC_BASE_URL`)
//!
//! When `KEPIK_PROVIDER` is unset, legacy proxy / compatible-chat routing and
//! the default `gemini-4-neon` fallback remain untouched. When `KEPIK_PROVIDER`
//! is set, resolution is strictly fail-closed: missing or invalid credentials,
//! malformed base URLs, or mismatched provider/model combinations are rejected
//! explicitly without ever falling back to a local proxy or another provider.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::net::IpAddr;

use kepik_core::provider::{validate_endpoint, ProviderClient, ProviderError, ProviderProtocol};

/// Pinned Anthropic Messages API version header for direct first-party routes.
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeProvider {
    OpenAi,
    Gemini,
    Anthropic,
}

impl NativeProvider {
    /// Parse an explicit `KEPIK_PROVIDER` selector value.
    pub fn parse_selector(selection: &str) -> io::Result<Self> {
        match selection {
            "openai" => Ok(Self::OpenAi),
            "google" => Ok(Self::Gemini),
            "anthropic" => Ok(Self::Anthropic),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "KEPIK_PROVIDER must be openai, google, or anthropic",
            )),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Gemini => "google",
            Self::Anthropic => "anthropic",
        }
    }

    pub fn protocol(self) -> ProviderProtocol {
        match self {
            Self::OpenAi => ProviderProtocol::OpenAiResponses,
            Self::Gemini => ProviderProtocol::Gemini,
            Self::Anthropic => ProviderProtocol::Anthropic,
        }
    }

    /// Official first-party origin used as the default `ProviderClient` base URL.
    pub fn base_url(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::Anthropic => "https://api.anthropic.com",
        }
    }

    /// Canonical first-party API endpoint / base path for this provider.
    pub fn default_endpoint_url(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1/responses",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Self::Anthropic => "https://api.anthropic.com/v1/messages",
        }
    }

    /// Ordered credential environment variable names accepted for this provider.
    pub fn api_key_env_vars(self) -> &'static [&'static str] {
        match self {
            Self::OpenAi => &["OPENAI_API_KEY"],
            Self::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            Self::Anthropic => &["ANTHROPIC_API_KEY"],
        }
    }

    /// Optional base URL override environment variable for testing or enterprise gateways.
    pub fn base_url_env_var(self) -> &'static str {
        match self {
            Self::OpenAi => "KEPIK_OPENAI_BASE_URL",
            Self::Gemini => "KEPIK_GEMINI_BASE_URL",
            Self::Anthropic => "KEPIK_ANTHROPIC_BASE_URL",
        }
    }

    /// Required `anthropic-version` header value, if applicable.
    pub fn anthropic_version(self) -> Option<&'static str> {
        match self {
            Self::Anthropic => Some(ANTHROPIC_API_VERSION),
            Self::OpenAi | Self::Gemini => None,
        }
    }

    #[cfg(test)]
    fn key_name(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
        }
    }
}

/// Resolved direct first-party provider route with pinned protocol, base URL,
/// dedicated credential, optional account label, and optional pinned model.
#[derive(Clone, PartialEq, Eq)]
pub struct FirstPartyRoute {
    provider: NativeProvider,
    base_url: String,
    api_key: String,
    api_key_source: &'static str,
    account: Option<String>,
    model: Option<String>,
}

impl fmt::Debug for FirstPartyRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FirstPartyRoute")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("api_key_source", &self.api_key_source)
            .field("account", &self.account)
            .field("model", &self.model)
            .finish()
    }
}

impl FirstPartyRoute {
    pub fn provider(&self) -> NativeProvider {
        self.provider
    }

    pub fn protocol(&self) -> ProviderProtocol {
        self.provider.protocol()
    }

    /// Normalized origin/base URL passed to [`ProviderClient`].
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Resolved API endpoint/base URL (including `/v1/responses`, `/v1beta`, or `/v1/messages`).
    pub fn endpoint_url(&self) -> String {
        match self.provider {
            NativeProvider::OpenAi => format!("{}/v1/responses", self.base_url),
            NativeProvider::Gemini => format!("{}/v1beta", self.base_url),
            NativeProvider::Anthropic => format!("{}/v1/messages", self.base_url),
        }
    }

    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    /// Name of the environment variable that supplied this route's credential.
    pub fn api_key_source(&self) -> &'static str {
        self.api_key_source
    }

    /// Optional non-secret account/profile label (`KEPIK_PROVIDER_ACCOUNT`).
    pub fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }

    /// Optional explicitly configured model (`KEPIK_MODEL`).
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Required `anthropic-version` header for Anthropic routes (`2023-06-01`).
    pub fn anthropic_version(&self) -> Option<&'static str> {
        self.provider.anthropic_version()
    }

    /// Admit a model ID for this direct route. Rejects malformed IDs, models
    /// belonging to another first-party provider, and mismatches against an
    /// explicitly pinned `KEPIK_MODEL`.
    pub fn admit_model(&self, model: &str) -> io::Result<()> {
        validate_model_for_provider(self.provider, model)?;
        if let Some(pinned) = self.model.as_deref() {
            if pinned != model {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "model {model:?} does not match pinned first-party model {pinned:?} for provider {:?}; refusing silent substitution",
                        self.provider.id()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Construct a direct [`ProviderClient`] pinned to this route's protocol,
    /// endpoint, and dedicated credential with no proxy and no redirects.
    ///
    /// Direct OpenAI Responses routes automatically set `store: false`.
    pub fn build_client(&self) -> Result<ProviderClient, ProviderError> {
        let client = ProviderClient::with_direct_protocol(
            &self.base_url,
            &self.api_key,
            self.provider.protocol(),
        )?;
        Ok(match self.provider {
            NativeProvider::OpenAi => client.with_responses_storage_disabled(),
            NativeProvider::Gemini | NativeProvider::Anthropic => client,
        })
    }
}

/// Validate that `model` is well-formed and does not belong to a conflicting
/// first-party provider. Rejects mismatches explicitly rather than silently
/// substituting another provider or model.
pub fn validate_model_for_provider(provider: NativeProvider, model: &str) -> io::Result<()> {
    if model.is_empty()
        || model.trim() != model
        || model.chars().any(char::is_control)
        || model.chars().any(char::is_whitespace)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "model ID for direct provider {:?} must be non-empty without whitespace or control characters",
                provider.id()
            ),
        ));
    }

    let lower = model.to_ascii_lowercase();
    if let Some((prefix, _)) = lower.split_once('/') {
        let prefix_provider = match prefix {
            "openai" => Some(NativeProvider::OpenAi),
            "google" | "gemini" => Some(NativeProvider::Gemini),
            "anthropic" | "claude" => Some(NativeProvider::Anthropic),
            _ => None,
        };
        if let Some(other) = prefix_provider {
            if other != provider {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "model {model:?} targets provider {:?}, which conflicts with direct provider {:?}; refusing silent substitution",
                        other.id(),
                        provider.id()
                    ),
                ));
            }
        }
    }

    let bare = lower
        .strip_prefix("models/")
        .or_else(|| lower.split_once('/').map(|(_, rest)| rest))
        .unwrap_or(lower.as_str());

    let family_provider = if bare.starts_with("claude-") {
        Some(NativeProvider::Anthropic)
    } else if bare.starts_with("gemini-") {
        Some(NativeProvider::Gemini)
    } else if bare.starts_with("gpt-")
        || bare == "o1"
        || bare.starts_with("o1-")
        || bare == "o3"
        || bare.starts_with("o3-")
        || bare == "o4"
        || bare.starts_with("o4-")
        || bare.starts_with("chatgpt-")
    {
        Some(NativeProvider::OpenAi)
    } else {
        None
    };

    if let Some(other) = family_provider {
        if other != provider {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "model {model:?} belongs to provider {:?} and is incompatible with direct provider {:?}; refusing silent substitution",
                    other.id(),
                    provider.id()
                ),
            ));
        }
    }

    Ok(())
}

/// Resolve an explicit direct first-party provider route from `OsString`
/// environment values.
///
/// An unset `KEPIK_PROVIDER` returns `Ok(None)` without consulting any API key
/// or override variable, preserving legacy proxy/compatible-chat routing and
/// default `gemini-4-neon` fallback behavior. Any invalid selector, non-UTF-8
/// value, missing/invalid dedicated API key, invalid base URL override, or
/// mismatched model fails closed with `io::ErrorKind::InvalidInput`.
pub fn resolve_first_party_route_os(
    env: &dyn Fn(&str) -> Option<OsString>,
) -> io::Result<Option<FirstPartyRoute>> {
    let Some(raw_selection) = env("KEPIK_PROVIDER") else {
        return Ok(None);
    };
    let selection = os_to_utf8("KEPIK_PROVIDER", raw_selection)?;
    let provider = NativeProvider::parse_selector(&selection)?;

    let account = match env("KEPIK_PROVIDER_ACCOUNT") {
        None => None,
        Some(raw) => {
            let value = os_to_utf8("KEPIK_PROVIDER_ACCOUNT", raw)?;
            if value.trim().is_empty() || value.chars().any(char::is_control) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "KEPIK_PROVIDER_ACCOUNT must be a nonblank value without control characters",
                ));
            }
            Some(value.trim().to_owned())
        }
    };

    let (api_key_source, api_key) = resolve_provider_api_key(provider, account.as_deref(), env)?;

    let base_url_var = provider.base_url_env_var();
    let base_url = match env(base_url_var) {
        None => provider.base_url().to_owned(),
        Some(raw) => {
            let value = os_to_utf8(base_url_var, raw)?;
            validate_and_normalize_base_url(provider, base_url_var, &value)?
        }
    };

    let model = match env("KEPIK_MODEL") {
        None => None,
        Some(raw) => {
            let value = os_to_utf8("KEPIK_MODEL", raw)?;
            validate_model_for_provider(provider, &value)?;
            Some(value)
        }
    };

    validate_endpoint(&base_url, &api_key).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "direct {} route endpoint configuration is invalid",
                provider.id()
            ),
        )
    })?;

    Ok(Some(FirstPartyRoute {
        provider,
        base_url,
        api_key,
        api_key_source,
        account,
        model,
    }))
}

/// Resolve an explicit direct first-party provider route from `String`
/// environment values.
pub fn resolve_first_party_route(
    env: &dyn Fn(&str) -> Option<String>,
) -> io::Result<Option<FirstPartyRoute>> {
    resolve_first_party_route_os(&|name| env(name).map(OsString::from))
}

fn resolve_provider_api_key(
    provider: NativeProvider,
    account: Option<&str>,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> io::Result<(&'static str, String)> {
    let vars = provider.api_key_env_vars();
    let account_suffix = account
        .map(|label| format!(" (account: {label})"))
        .unwrap_or_default();

    for &var_name in vars {
        if let Some(raw) = env(var_name) {
            let value = os_to_utf8(var_name, raw)?;
            if value.trim().is_empty() || value.chars().any(char::is_control) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "direct {} route requires {var_name} to be set to a nonblank value without control characters{account_suffix} (no proxy or provider fallback)",
                        provider.id()
                    ),
                ));
            }
            return Ok((var_name, value));
        }
    }

    let expected = vars.join(" or ");
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "direct {} route requires {expected} to be set to a nonblank value without control characters{account_suffix} (no proxy or provider fallback)",
            provider.id()
        ),
    ))
}

fn validate_and_normalize_base_url(
    provider: NativeProvider,
    env_name: &str,
    raw: &str,
) -> io::Result<String> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{env_name} must be a nonblank http(s):// URL without control characters"),
        ));
    }
    let trimmed = raw.trim();
    let (scheme, rest) = if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{env_name} must use https:// (or http:// for loopback only)"),
        ));
    };

    if rest.contains('?') || rest.contains('#') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{env_name} must not include a query string or fragment"),
        ));
    }

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };

    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{env_name} must specify a valid host"),
        ));
    }
    if authority.contains('@') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{env_name} must not embed credentials (user:password)"),
        ));
    }

    let host = extract_host(authority).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{env_name} must specify a valid host and optional port"),
        )
    })?;

    if scheme == "http" && !is_loopback_host(host) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{env_name} must use https:// for non-loopback hosts"),
        ));
    }

    let normalized_path = normalize_provider_path(provider, path);
    Ok(format!("{scheme}://{authority}{normalized_path}"))
}

fn extract_host(authority: &str) -> Option<&str> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        if host.is_empty() {
            return None;
        }
        let after = &rest[end + 1..];
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            port.parse::<u16>().ok()?;
        }
        return Some(host);
    }

    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            port.parse::<u16>().ok()?;
            Some(host)
        }
        Some(_) => None,
        None => Some(authority),
    }
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn normalize_provider_path(provider: NativeProvider, path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    let stripped = match provider {
        NativeProvider::OpenAi => trimmed
            .strip_suffix("/v1/responses")
            .or_else(|| trimmed.strip_suffix("/v1"))
            .unwrap_or(trimmed),
        NativeProvider::Gemini => trimmed.strip_suffix("/v1beta").unwrap_or(trimmed),
        NativeProvider::Anthropic => trimmed
            .strip_suffix("/v1/messages")
            .or_else(|| trimmed.strip_suffix("/v1"))
            .unwrap_or(trimmed),
    };
    stripped.trim_end_matches('/')
}

fn os_to_utf8(name: &str, value: OsString) -> io::Result<String> {
    value.into_string().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} must contain valid UTF-8"),
        )
    })
}

#[cfg(test)]
pub(crate) struct NativeProviderConfig {
    pub(crate) provider: NativeProvider,
    pub(crate) api_key: String,
}

/// Resolve an explicit native route. An unset selector leaves legacy routing untouched;
/// an invalid selector or unusable dedicated key never falls back.
#[cfg(test)]
pub(crate) fn resolve_native_provider(
    env: &dyn Fn(&str) -> Option<String>,
) -> io::Result<Option<NativeProviderConfig>> {
    let Some(selection) = env("KEPIK_PROVIDER") else {
        return Ok(None);
    };
    let provider = NativeProvider::parse_selector(&selection)?;

    let key_name = provider.key_name();
    let api_key = env(key_name)
        .filter(|key| !key.trim().is_empty() && !key.chars().any(char::is_control))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{key_name} must be set to a nonblank value without control characters"),
            )
        })?;
    Ok(Some(NativeProviderConfig { provider, api_key }))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn unset_does_not_consult_any_key_or_legacy_setting() {
        let route = resolve_native_provider(&|name| {
            assert_eq!(name, "KEPIK_PROVIDER");
            None
        })
        .unwrap();
        assert!(route.is_none());
    }

    #[test]
    fn explicit_routes_pin_origin_and_protocol_and_only_read_their_own_key() {
        for (id, provider, protocol, origin, key_name) in [
            (
                "openai",
                NativeProvider::OpenAi,
                ProviderProtocol::OpenAiResponses,
                "https://api.openai.com",
                "OPENAI_API_KEY",
            ),
            (
                "google",
                NativeProvider::Gemini,
                ProviderProtocol::Gemini,
                "https://generativelanguage.googleapis.com",
                "GEMINI_API_KEY",
            ),
            (
                "anthropic",
                NativeProvider::Anthropic,
                ProviderProtocol::Anthropic,
                "https://api.anthropic.com",
                "ANTHROPIC_API_KEY",
            ),
        ] {
            let lookups = RefCell::new(Vec::new());
            let route = resolve_native_provider(&|name| {
                lookups.borrow_mut().push(name.to_owned());
                match name {
                    "KEPIK_PROVIDER" => Some(id.into()),
                    name if name == key_name => Some("dummy-native-key".into()),
                    _ => panic!("unexpected lookup: {name}"),
                }
            })
            .unwrap()
            .expect("explicit provider should resolve");

            assert_eq!(lookups.into_inner(), ["KEPIK_PROVIDER", key_name]);
            assert_eq!(route.provider, provider);
            assert_eq!(route.provider.id(), id);
            assert_eq!(route.provider.protocol(), protocol);
            assert_eq!(route.provider.base_url(), origin);
            assert!(route.api_key == "dummy-native-key");
        }
    }

    #[test]
    fn unknown_or_blank_selectors_fail_without_looking_up_a_key_or_echoing_input() {
        for selection in ["", " \t ", "gemini", " openai", "https://dummy.invalid"] {
            let result = resolve_native_provider(&|name| {
                assert_eq!(name, "KEPIK_PROVIDER");
                Some(selection.into())
            });
            let Err(error) = result else {
                panic!("invalid selector should fail");
            };
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                error.to_string(),
                "KEPIK_PROVIDER must be openai, google, or anthropic"
            );
        }
    }

    #[test]
    fn missing_blank_or_control_character_key_fails_without_fallback_or_echo() {
        for api_key in [None, Some(""), Some(" \t "), Some("dummy-secret\n")] {
            let lookups = RefCell::new(Vec::new());
            let result = resolve_native_provider(&|name| {
                lookups.borrow_mut().push(name.to_owned());
                match name {
                    "KEPIK_PROVIDER" => Some("google".into()),
                    "GEMINI_API_KEY" => api_key.map(str::to_owned),
                    _ => panic!("unexpected lookup: {name}"),
                }
            });
            let Err(error) = result else {
                panic!("unusable key should fail");
            };
            assert_eq!(lookups.into_inner(), ["KEPIK_PROVIDER", "GEMINI_API_KEY"]);
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                error.to_string(),
                "GEMINI_API_KEY must be set to a nonblank value without control characters"
            );
        }
    }

    #[test]
    fn first_party_route_unset_does_not_consult_keys_or_legacy_vars() {
        let route = resolve_first_party_route(&|name| {
            assert_eq!(name, "KEPIK_PROVIDER");
            None
        })
        .unwrap();
        assert!(route.is_none());
    }

    #[test]
    fn first_party_route_resolves_defaults_for_all_three_providers() {
        for (selector, provider, protocol, base_url, endpoint_url, key_var, version) in [
            (
                "openai",
                NativeProvider::OpenAi,
                ProviderProtocol::OpenAiResponses,
                "https://api.openai.com",
                "https://api.openai.com/v1/responses",
                "OPENAI_API_KEY",
                None,
            ),
            (
                "google",
                NativeProvider::Gemini,
                ProviderProtocol::Gemini,
                "https://generativelanguage.googleapis.com",
                "https://generativelanguage.googleapis.com/v1beta",
                "GEMINI_API_KEY",
                None,
            ),
            (
                "anthropic",
                NativeProvider::Anthropic,
                ProviderProtocol::Anthropic,
                "https://api.anthropic.com",
                "https://api.anthropic.com/v1/messages",
                "ANTHROPIC_API_KEY",
                Some(ANTHROPIC_API_VERSION),
            ),
        ] {
            let route = resolve_first_party_route(&|name| match name {
                "KEPIK_PROVIDER" => Some(selector.into()),
                name if name == key_var => Some("sk-direct-test".into()),
                "KEPIK_BASE_URL" | "KEPIK_API_KEY" => {
                    panic!("legacy env var {name} must not be consulted")
                }
                _ => None,
            })
            .unwrap()
            .expect("first-party route should resolve");

            assert_eq!(route.provider(), provider);
            assert_eq!(route.protocol(), protocol);
            assert_eq!(route.base_url(), base_url);
            assert_eq!(route.endpoint_url(), endpoint_url);
            assert_eq!(route.api_key(), "sk-direct-test");
            assert_eq!(route.api_key_source(), key_var);
            assert_eq!(route.anthropic_version(), version);
            let debug_repr = format!("{route:?}");
            assert!(debug_repr.contains("[REDACTED]"));
            assert!(!debug_repr.contains("sk-direct-test"));
        }
    }

    #[test]
    fn gemini_route_accepts_google_api_key_when_gemini_api_key_is_unset() {
        let route = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some("google".into()),
            "GOOGLE_API_KEY" => Some("google-fallback-key".into()),
            _ => None,
        })
        .unwrap()
        .expect("google route should accept GOOGLE_API_KEY");

        assert_eq!(route.provider(), NativeProvider::Gemini);
        assert_eq!(route.api_key(), "google-fallback-key");
        assert_eq!(route.api_key_source(), "GOOGLE_API_KEY");
    }

    #[test]
    fn gemini_blank_primary_key_fails_closed_instead_of_falling_through() {
        let err = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some("google".into()),
            "GEMINI_API_KEY" => Some("   ".into()),
            "GOOGLE_API_KEY" => Some("google-secondary-key".into()),
            _ => None,
        })
        .unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(err.to_string().contains("GEMINI_API_KEY"));
        assert!(!err.to_string().contains("google-secondary-key"));
    }

    #[test]
    fn missing_api_key_fails_closed_naming_env_var_and_account() {
        let err = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some("anthropic".into()),
            "KEPIK_PROVIDER_ACCOUNT" => Some("work-prod".into()),
            "KEPIK_API_KEY" => Some("proxy-secret-must-not-be-used".into()),
            "OPENAI_API_KEY" => Some("other-provider-key".into()),
            _ => None,
        })
        .unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let msg = err.to_string();
        assert!(msg.contains("ANTHROPIC_API_KEY"), "{msg}");
        assert!(msg.contains("work-prod"), "{msg}");
        assert!(!msg.contains("proxy-secret-must-not-be-used"));
    }

    #[test]
    fn base_url_override_normalizes_and_rejects_non_loopback_http() {
        let route = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some("openai".into()),
            "OPENAI_API_KEY" => Some("sk-loopback".into()),
            "KEPIK_OPENAI_BASE_URL" => Some("http://127.0.0.1:18080/v1/responses/".into()),
            _ => None,
        })
        .unwrap()
        .unwrap();
        assert_eq!(route.base_url(), "http://127.0.0.1:18080");
        assert_eq!(route.endpoint_url(), "http://127.0.0.1:18080/v1/responses");

        let gemini_route = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some("google".into()),
            "GEMINI_API_KEY" => Some("gk-loopback".into()),
            "KEPIK_GEMINI_BASE_URL" => Some("http://localhost:18081/v1beta/".into()),
            _ => None,
        })
        .unwrap()
        .unwrap();
        assert_eq!(gemini_route.base_url(), "http://localhost:18081");
        assert_eq!(gemini_route.endpoint_url(), "http://localhost:18081/v1beta");

        let err = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some("openai".into()),
            "OPENAI_API_KEY" => Some("sk-test".into()),
            "KEPIK_OPENAI_BASE_URL" => Some("http://api.example.com/v1".into()),
            _ => None,
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(err.to_string().contains("KEPIK_OPENAI_BASE_URL"));
        assert!(err.to_string().contains("https://"));
    }

    #[test]
    fn mismatched_provider_and_model_is_rejected_explicitly() {
        assert!(validate_model_for_provider(NativeProvider::OpenAi, "gpt-5.4").is_ok());
        assert!(validate_model_for_provider(NativeProvider::Gemini, "gemini-2.5-pro").is_ok());
        assert!(
            validate_model_for_provider(NativeProvider::Anthropic, "claude-sonnet-4-6").is_ok()
        );

        for (provider, bad_model) in [
            (NativeProvider::OpenAi, "claude-sonnet-4-6"),
            (NativeProvider::OpenAi, "gemini-4-neon"),
            (NativeProvider::OpenAi, "anthropic/claude-opus-4-6"),
            (NativeProvider::Gemini, "gpt-5.4"),
            (NativeProvider::Gemini, "claude-opus-4-6"),
            (NativeProvider::Anthropic, "gpt-5.4"),
            (NativeProvider::Anthropic, "gemini-2.5-pro"),
            (NativeProvider::Anthropic, "openai/custom-model"),
        ] {
            let err = validate_model_for_provider(provider, bad_model).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(
                err.to_string().contains("refusing silent substitution"),
                "{}",
                err
            );
        }
    }
}

use std::io;

use kepik_core::provider::ProviderProtocol;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeProvider {
    OpenAi,
    Gemini,
    Anthropic,
}

impl NativeProvider {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Gemini => "google",
            Self::Anthropic => "anthropic",
        }
    }

    pub(crate) fn protocol(self) -> ProviderProtocol {
        match self {
            Self::OpenAi => ProviderProtocol::OpenAiResponses,
            Self::Gemini => ProviderProtocol::Gemini,
            Self::Anthropic => ProviderProtocol::Anthropic,
        }
    }

    pub(crate) fn base_url(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::Anthropic => "https://api.anthropic.com",
        }
    }

    fn key_name(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
        }
    }
}

pub(crate) struct NativeProviderConfig {
    pub(crate) provider: NativeProvider,
    pub(crate) api_key: String,
}

/// Resolve an explicit native route. An unset selector leaves legacy routing untouched;
/// an invalid selector or unusable dedicated key never falls back.
pub(crate) fn resolve_native_provider(
    env: &dyn Fn(&str) -> Option<String>,
) -> io::Result<Option<NativeProviderConfig>> {
    let Some(selection) = env("KEPIK_PROVIDER") else {
        return Ok(None);
    };
    let provider = match selection.as_str() {
        "openai" => NativeProvider::OpenAi,
        "google" => NativeProvider::Gemini,
        "anthropic" => NativeProvider::Anthropic,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "KEPIK_PROVIDER must be openai, google, or anthropic",
            ));
        }
    };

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
}

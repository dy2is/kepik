//! Exact-key lookup of caller-supplied native endpoint evidence.

use crate::provider::ProviderProtocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstPartyProvider {
    OpenAi,
    Google,
    Anthropic,
}

impl FirstPartyProvider {
    fn owns(self, protocol: ProviderProtocol) -> bool {
        matches!(
            (self, protocol),
            (
                Self::OpenAi,
                ProviderProtocol::OpenAi | ProviderProtocol::OpenAiResponses
            ) | (Self::Google, ProviderProtocol::Gemini)
                | (Self::Anthropic, ProviderProtocol::Anthropic)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointKey<'a> {
    pub provider: FirstPartyProvider,
    /// Exact wire ID, including case. No aliases are resolved by this lookup.
    pub model_id: &'a str,
    pub protocol: ProviderProtocol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceSource {
    OfficialProvider,
    RegistryHint,
    GatewayTransport,
}

/// Freshness is assessed by the caller; the lookup never reads the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceFreshness {
    Current,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointFact<'a> {
    pub key: EndpointKey<'a>,
    pub source: EvidenceSource,
    pub freshness: EvidenceFreshness,
    /// An explicit positive or negative claim, not absence from a listing.
    /// An official claim for an alias requires authoritative binding to that
    /// exact wire ID.
    pub supports_protocol: bool,
}

pub const ENDPOINT_EVIDENCE_SCHEMA_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy)]
pub struct EndpointEvidence<'a> {
    pub schema_version: u16,
    pub facts: &'a [EndpointFact<'a>],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeSupport {
    Supported,
    Unsupported,
    Unknown,
}

/// Only unanimous, current official claims for the exact key yield a native
/// verdict. This does not verify provenance or recommend a different route.
pub fn native_support(key: EndpointKey<'_>, evidence: EndpointEvidence<'_>) -> NativeSupport {
    if evidence.schema_version != ENDPOINT_EVIDENCE_SCHEMA_VERSION
        || !key.provider.owns(key.protocol)
    {
        return NativeSupport::Unknown;
    }

    let mut claim = None;
    for fact in evidence.facts {
        if fact.key != key
            || fact.source != EvidenceSource::OfficialProvider
            || fact.freshness != EvidenceFreshness::Current
        {
            continue;
        }
        let supports = fact.supports_protocol;
        if claim.is_some_and(|previous| previous != supports) {
            return NativeSupport::Unknown;
        }
        claim = Some(supports);
    }
    match claim {
        Some(true) => NativeSupport::Supported,
        Some(false) => NativeSupport::Unsupported,
        None => NativeSupport::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESPONSES: EndpointKey<'static> = EndpointKey {
        provider: FirstPartyProvider::OpenAi,
        model_id: "Qx:7/AbC-0",
        protocol: ProviderProtocol::OpenAiResponses,
    };
    const CHAT: EndpointKey<'static> = EndpointKey {
        protocol: ProviderProtocol::OpenAi,
        ..RESPONSES
    };

    fn official(key: EndpointKey<'_>, supports_protocol: bool) -> EndpointFact<'_> {
        EndpointFact {
            key,
            source: EvidenceSource::OfficialProvider,
            freshness: EvidenceFreshness::Current,
            supports_protocol,
        }
    }

    fn lookup(key: EndpointKey<'_>, facts: &[EndpointFact<'_>]) -> NativeSupport {
        native_support(
            key,
            EndpointEvidence {
                schema_version: ENDPOINT_EVIDENCE_SCHEMA_VERSION,
                facts,
            },
        )
    }

    #[test]
    fn translating_gateway_accepts_both_protocols_but_proves_neither_natively() {
        let gateway = [RESPONSES, CHAT].map(|key| EndpointFact {
            source: EvidenceSource::GatewayTransport,
            ..official(key, true)
        });
        assert_eq!(lookup(RESPONSES, &gateway), NativeSupport::Unknown);
        assert_eq!(lookup(CHAT, &gateway), NativeSupport::Unknown);

        let registry = EndpointFact {
            source: EvidenceSource::RegistryHint,
            ..official(CHAT, true)
        };
        let facts = [gateway[0], gateway[1], registry, official(RESPONSES, true)];
        assert_eq!(lookup(RESPONSES, &facts), NativeSupport::Supported);
        assert_eq!(lookup(CHAT, &facts), NativeSupport::Unknown);
        assert_eq!(
            lookup(CHAT, &[gateway[1], registry, official(CHAT, false)]),
            NativeSupport::Unsupported
        );
    }

    #[test]
    fn matches_provider_model_and_protocol_exactly() {
        let facts = [official(RESPONSES, true)];
        for key in [
            EndpointKey {
                provider: FirstPartyProvider::Google,
                ..RESPONSES
            },
            EndpointKey {
                provider: FirstPartyProvider::Anthropic,
                ..RESPONSES
            },
            EndpointKey {
                model_id: "Qx:7/abc-0",
                ..RESPONSES
            },
            EndpointKey {
                model_id: "Qx:7/AbC",
                ..RESPONSES
            },
            CHAT,
        ] {
            assert_eq!(lookup(key, &facts), NativeSupport::Unknown, "{key:?}");
        }
    }

    #[test]
    fn a_provider_cannot_vouch_for_another_providers_native_protocol() {
        let mislabeled = EndpointKey {
            provider: FirstPartyProvider::Google,
            ..RESPONSES
        };
        assert_eq!(
            lookup(mislabeled, &[official(mislabeled, true)]),
            NativeSupport::Unknown
        );
    }

    #[test]
    fn alias_requires_an_official_claim_at_its_exact_key() {
        let alias = EndpointKey {
            model_id: "Vn:93",
            ..RESPONSES
        };
        let exact = official(RESPONSES, true);
        let registry_alias = EndpointFact {
            source: EvidenceSource::RegistryHint,
            ..official(alias, true)
        };
        assert_eq!(
            lookup(alias, &[exact, registry_alias]),
            NativeSupport::Unknown
        );
        assert_eq!(
            lookup(alias, &[exact, official(alias, true)]),
            NativeSupport::Supported
        );
    }

    #[test]
    fn missing_stale_conflicting_or_unrecognized_evidence_is_unknown() {
        let positive = official(CHAT, true);
        let negative = official(CHAT, false);
        let stale = EndpointFact {
            freshness: EvidenceFreshness::Stale,
            ..negative
        };
        for facts in [
            &[][..],
            &[stale],
            &[positive, negative],
            &[negative, positive],
        ] {
            assert_eq!(lookup(CHAT, facts), NativeSupport::Unknown);
        }
        assert_eq!(
            lookup(CHAT, &[stale, positive, positive]),
            NativeSupport::Supported
        );
        assert_eq!(
            native_support(
                CHAT,
                EndpointEvidence {
                    schema_version: ENDPOINT_EVIDENCE_SCHEMA_VERSION + 1,
                    facts: &[positive],
                },
            ),
            NativeSupport::Unknown
        );
    }
}

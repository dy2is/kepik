use kepik_core::model_catalog::{
    compatibility::{
        native_support, EndpointEvidence, EndpointKey, FirstPartyProvider, NativeSupport,
        ENDPOINT_EVIDENCE_SCHEMA_VERSION,
    },
    openai_snapshot::OpenAiSnapshot,
};
use kepik_core::provider::ProviderProtocol;

#[test]
fn reviewed_fixture_keeps_exact_endpoint_facts_and_expires_without_reloading() {
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../bench/fixtures/model-compatibility/openai-endpoints-v1.json"
    ));
    const OBSERVED_AT: u64 = 1_795_683_791;
    const TTL: u64 = 86_400;
    let snapshot = OpenAiSnapshot::from_reviewed_bytes(bytes, TTL).unwrap();
    let current = snapshot.endpoint_facts_at(OBSERVED_AT);
    let expired = snapshot.endpoint_facts_at(OBSERVED_AT + TTL);
    let at = |id, protocol, facts| {
        native_support(
            EndpointKey {
                provider: FirstPartyProvider::OpenAi,
                model_id: id,
                protocol,
            },
            EndpointEvidence {
                schema_version: ENDPOINT_EVIDENCE_SCHEMA_VERSION,
                facts,
            },
        )
    };

    for (id, responses, chat) in [
        (
            "gpt-5.4-pro",
            NativeSupport::Supported,
            NativeSupport::Unsupported,
        ),
        (
            "gpt-6.2-sol",
            NativeSupport::Supported,
            NativeSupport::Supported,
        ),
        (
            "text-embedding-3-small",
            NativeSupport::Unsupported,
            NativeSupport::Unsupported,
        ),
        (
            "opaque-unverified-alias",
            NativeSupport::Unknown,
            NativeSupport::Unknown,
        ),
    ] {
        for (protocol, expected) in [
            (ProviderProtocol::OpenAiResponses, responses),
            (ProviderProtocol::OpenAi, chat),
        ] {
            assert_eq!(at(id, protocol, &current), expected);
            assert_eq!(at(id, protocol, &expired), NativeSupport::Unknown);
        }
    }
}

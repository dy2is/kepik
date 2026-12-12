//! Offline endpoint evidence from a caller-reviewed OpenAI model card snapshot.
//!
//! The caller must verify the source bytes and that each flag is an explicit
//! claim for that exact wire ID. URL and SHA-256 format checks do not verify
//! source authenticity or bind the snapshot to the contents of a model card.

use std::{collections::BTreeSet, fmt, marker::PhantomData};

use serde::{
    de::{value::MapAccessDeserializer, MapAccess, Visitor},
    Deserialize, Deserializer,
};

use super::compatibility::{
    EndpointFact, EndpointKey, EvidenceFreshness, EvidenceSource, FirstPartyProvider,
};
use crate::provider::ProviderProtocol;

const SCHEMA_VERSION: u16 = 1;
const CARD_PREFIX: &str = "https://developers.openai.com/api/docs/models/";
const MAX_BYTES: usize = 256 * 1024;
const MAX_MODELS: usize = 256;
const MAX_MODEL_ID_BYTES: usize = 128;
pub const MAX_TTL_SECONDS: u64 = 90 * 24 * 60 * 60;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    #[error("OpenAI snapshot exceeds the byte limit")]
    ByteLimit,
    #[error("OpenAI snapshot exceeds the model limit")]
    ModelLimit,
    #[error("OpenAI snapshot has malformed JSON or fields")]
    Malformed,
    #[error("OpenAI snapshot schema version is not supported")]
    SchemaVersion,
    #[error("OpenAI snapshot freshness TTL is outside the allowed range")]
    InvalidTtl,
    #[error("OpenAI snapshot contains an invalid model ID")]
    InvalidModelId,
    #[error("OpenAI snapshot contains a duplicate model ID")]
    DuplicateModelId,
    #[error("OpenAI snapshot source URL is not the exact official model card URL")]
    InvalidSourceUrl,
    #[error("OpenAI snapshot observation time must be positive")]
    InvalidObservationTime,
    #[error("OpenAI snapshot source digest is not 64 lowercase hexadecimal characters")]
    InvalidDigest,
}

pub struct OpenAiSnapshot {
    models: Vec<Object<SnapshotModel>>,
    ttl_s: u64,
}

impl OpenAiSnapshot {
    /// Load reviewed local artifact bytes without I/O, with an explicit TTL in
    /// `1..=MAX_TTL_SECONDS`. Loading the artifact does not freeze its age.
    pub fn from_reviewed_bytes(bytes: &[u8], ttl_s: u64) -> Result<Self, SnapshotError> {
        if !(1..=MAX_TTL_SECONDS).contains(&ttl_s) {
            return Err(SnapshotError::InvalidTtl);
        }
        // Bound work and allocation before deserializing any fields.
        if bytes.len() > MAX_BYTES {
            return Err(SnapshotError::ByteLimit);
        }
        let Object(document): Object<Document> =
            serde_json::from_slice(bytes).map_err(|_| SnapshotError::Malformed)?;
        if document.schema_version != SCHEMA_VERSION {
            return Err(SnapshotError::SchemaVersion);
        }
        if document.models.len() > MAX_MODELS {
            return Err(SnapshotError::ModelLimit);
        }
        {
            let mut seen = BTreeSet::new();
            for Object(model) in &document.models {
                model.validate()?;
                if !seen.insert(model.model_id.as_str()) {
                    return Err(SnapshotError::DuplicateModelId);
                }
            }
        }
        Ok(Self {
            models: document.models,
            ttl_s,
        })
    }

    /// Convert explicit flags to exact OpenAI keys for compatibility lookup.
    /// Pass the current epoch at each admission. Both expired and future-dated
    /// observations produce only stale facts, even with a cached artifact.
    pub fn endpoint_facts_at(&self, now_unix_s: u64) -> Vec<EndpointFact<'_>> {
        self.models
            .iter()
            .flat_map(|Object(model)| {
                let freshness = match now_unix_s.checked_sub(model.observed_at_unix_s) {
                    Some(age) if age < self.ttl_s => EvidenceFreshness::Current,
                    _ => EvidenceFreshness::Stale,
                };
                [
                    (ProviderProtocol::OpenAiResponses, model.responses),
                    (ProviderProtocol::OpenAi, model.chat_completions),
                ]
                .into_iter()
                .filter_map(move |(protocol, claim)| {
                    claim.map(|supports_protocol| EndpointFact {
                        key: EndpointKey {
                            provider: FirstPartyProvider::OpenAi,
                            model_id: &model.model_id,
                            protocol,
                        },
                        source: EvidenceSource::OfficialProvider,
                        freshness,
                        supports_protocol,
                    })
                })
            })
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema_version: u16,
    models: Vec<Object<SnapshotModel>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotModel {
    model_id: String,
    source_url: String,
    observed_at_unix_s: u64,
    source_sha256: String,
    #[serde(default, deserialize_with = "optional_flag")]
    responses: Option<bool>,
    #[serde(default, deserialize_with = "optional_flag")]
    chat_completions: Option<bool>,
}

impl SnapshotModel {
    fn validate(&self) -> Result<(), SnapshotError> {
        let id = self.model_id.as_str();
        if id.is_empty()
            || id.len() > MAX_MODEL_ID_BYTES
            || !matches!(id.as_bytes()[0], b'a'..=b'z' | b'0'..=b'9')
            || id.contains("..")
            || !id.bytes().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b'.')
            })
        {
            return Err(SnapshotError::InvalidModelId);
        }
        if self
            .source_url
            .strip_prefix(CARD_PREFIX)
            .and_then(|path| path.strip_suffix(".md"))
            != Some(id)
        {
            return Err(SnapshotError::InvalidSourceUrl);
        }
        if self.observed_at_unix_s == 0 {
            return Err(SnapshotError::InvalidObservationTime);
        }
        if self.source_sha256.len() != 64
            || !self
                .source_sha256
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        {
            return Err(SnapshotError::InvalidDigest);
        }
        Ok(())
    }
}

fn optional_flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(deserializer).map(Some)
}

// Serde's derived structs can also accept positional arrays. Require a JSON
// object while retaining the derived checks for duplicate and unknown fields.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a snapshot JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_catalog::compatibility::{
        native_support, EndpointEvidence, NativeSupport, ENDPOINT_EVIDENCE_SCHEMA_VERSION,
    };
    use serde_json::{json, Value};

    const ID: &str = "example-2026-01-01";
    const OBSERVED: u64 = 100;
    const TTL: u64 = 20;

    fn row(id: &str) -> Value {
        json!({
            "model_id": id,
            "source_url": format!("{CARD_PREFIX}{id}.md"),
            "observed_at_unix_s": OBSERVED,
            "source_sha256": "a".repeat(64),
            "responses": true,
            "chat_completions": false,
        })
    }

    fn load(models: Vec<Value>) -> Result<OpenAiSnapshot, SnapshotError> {
        let bytes = json!({"schema_version": 1, "models": models}).to_string();
        OpenAiSnapshot::from_reviewed_bytes(bytes.as_bytes(), TTL)
    }

    fn lookup(
        snapshot: &OpenAiSnapshot,
        id: &str,
        protocol: ProviderProtocol,
        now: u64,
    ) -> NativeSupport {
        native_support(
            EndpointKey {
                provider: FirstPartyProvider::OpenAi,
                model_id: id,
                protocol,
            },
            EndpointEvidence {
                schema_version: ENDPOINT_EVIDENCE_SCHEMA_VERSION,
                facts: &snapshot.endpoint_facts_at(now),
            },
        )
    }

    #[test]
    fn only_current_explicit_claims_for_the_exact_version_count() {
        let snapshot = load(vec![row(ID)]).unwrap();
        for now in [OBSERVED, OBSERVED + TTL - 1] {
            assert_eq!(
                lookup(&snapshot, ID, ProviderProtocol::OpenAiResponses, now),
                NativeSupport::Supported
            );
            assert_eq!(
                lookup(&snapshot, ID, ProviderProtocol::OpenAi, now),
                NativeSupport::Unsupported
            );
            for other in ["example", "Example-2026-01-01", "example-2026-01-02"] {
                assert_eq!(
                    lookup(&snapshot, other, ProviderProtocol::OpenAiResponses, now),
                    NativeSupport::Unknown
                );
            }
        }
        for now in [OBSERVED - 1, OBSERVED + TTL, u64::MAX] {
            for protocol in [ProviderProtocol::OpenAi, ProviderProtocol::OpenAiResponses] {
                assert_eq!(lookup(&snapshot, ID, protocol, now), NativeSupport::Unknown);
            }
        }
        let mut missing = row(ID);
        missing.as_object_mut().unwrap().remove("chat_completions");
        let snapshot = load(vec![missing]).unwrap();
        assert_eq!(
            lookup(&snapshot, ID, ProviderProtocol::OpenAi, OBSERVED),
            NativeSupport::Unknown
        );
    }

    #[test]
    fn rejects_confusable_card_sources_and_slugs() {
        for url in [
            format!("https://preprod.developers.openai.com/api/docs/models/{ID}.md"),
            format!("https://developers.openai.com.example/api/docs/models/{ID}.md"),
            format!("{CARD_PREFIX}{ID}-preprod.md"),
            format!("{CARD_PREFIX}{ID}.md?env=prod"),
            format!("{CARD_PREFIX}alias.md"),
        ] {
            let mut model = row(ID);
            model["source_url"] = json!(url);
            assert_eq!(
                load(vec![model]).err(),
                Some(SnapshotError::InvalidSourceUrl)
            );
        }
        for id in ["", ".", "..", "a..b", "a/b", "a%2fb", "a b", "Ab", "é"] {
            assert_eq!(
                load(vec![row(id)]).err(),
                Some(SnapshotError::InvalidModelId)
            );
        }
    }

    #[test]
    fn rejects_invalid_shape_metadata_and_limits() {
        assert_eq!(
            load(vec![row(ID), row(ID)]).err(),
            Some(SnapshotError::DuplicateModelId)
        );
        for (field, value, error) in [
            (
                "observed_at_unix_s",
                json!(0),
                SnapshotError::InvalidObservationTime,
            ),
            (
                "source_sha256",
                json!("A".repeat(64)),
                SnapshotError::InvalidDigest,
            ),
            ("responses", Value::Null, SnapshotError::Malformed),
        ] {
            let mut model = row(ID);
            model[field] = value;
            assert_eq!(load(vec![model]).err(), Some(error));
        }
        for bytes in [
            &b"[1,[]]"[..],
            &b"{\"schema_version\":1,\"models\":[[]]}"[..],
            &b"{\"schema_version\":1,\"schema_version\":1,\"models\":[]}"[..],
            &b"{\"schema_version\":1,\"models\":[],\"extra\":true}"[..],
        ] {
            assert_eq!(
                OpenAiSnapshot::from_reviewed_bytes(bytes, TTL).err(),
                Some(SnapshotError::Malformed)
            );
        }
        assert_eq!(
            OpenAiSnapshot::from_reviewed_bytes(b"{\"schema_version\":2,\"models\":[]}", TTL).err(),
            Some(SnapshotError::SchemaVersion)
        );
        assert_eq!(
            load(vec![row(ID); MAX_MODELS + 1]).err(),
            Some(SnapshotError::ModelLimit)
        );
        assert_eq!(
            OpenAiSnapshot::from_reviewed_bytes(&vec![b' '; MAX_BYTES + 1], TTL).err(),
            Some(SnapshotError::ByteLimit)
        );
        for ttl in [0, MAX_TTL_SECONDS + 1] {
            assert_eq!(
                OpenAiSnapshot::from_reviewed_bytes(b"", ttl).err(),
                Some(SnapshotError::InvalidTtl)
            );
        }
    }
}

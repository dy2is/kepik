//! Offline Models.dev v1 discovery only. An offering is not an endpoint fact,
//! protocol claim, or source of provider settings.

use std::{collections::BTreeMap, fmt, marker::PhantomData, sync::LazyLock};

use regex::Regex;
use serde::{de, Deserialize, Deserializer};
use thiserror::Error;

// The reviewed feed was ~6.84 MB: 326 providers, 10,049 models, at most
// 608 models at one provider. Limits apply to the whole input, never a prefix.
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_PROVIDERS: usize = 1024;
const MAX_MODELS_PER_PROVIDER: usize = 2048;
const MAX_MODELS: usize = 32_768;
const MAX_ID_BYTES: usize = 256;
const MAX_LABEL_BYTES: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub struct CommunityIndex {
    providers: BTreeMap<String, BTreeMap<String, CommunityModel>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CommunityModel {
    pub label: String,
    /// An untrusted discovery hint; never used for lookup or routing.
    pub canonical_model_id_hint: Option<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CommunityIndexError {
    #[error("community catalog exceeds the byte limit")]
    ByteLimit,
    #[error("community catalog exceeds an entry limit")]
    EntryLimit,
    #[error("invalid community catalog v1 JSON or structure")]
    InvalidShape,
    #[error("invalid or mismatched community catalog provider ID")]
    InvalidProviderId,
    #[error("invalid or mismatched community catalog model ID")]
    InvalidModelId,
    #[error("invalid community catalog display label")]
    InvalidLabel,
    #[error("invalid community catalog canonical model ID hint")]
    InvalidCanonicalHint,
}

impl CommunityIndex {
    /// Parse caller-supplied v1 bytes. Invalid or oversized catalogs are
    /// rejected as a whole. Only offering IDs, labels and hints are retained.
    pub fn from_v1_json(bytes: &[u8]) -> Result<Self, CommunityIndexError> {
        use CommunityIndexError::*;

        if bytes.len() > MAX_JSON_BYTES {
            return Err(ByteLimit);
        }
        let UniqueMap(providers) =
            serde_json::from_slice::<UniqueMap<V1Provider>>(bytes).map_err(|_| InvalidShape)?;
        if providers.len() > MAX_PROVIDERS {
            return Err(EntryLimit);
        }

        let mut total_models = 0;
        let mut index = BTreeMap::new();
        for (provider_id, provider) in providers {
            if provider_id != provider.id || !valid_id(&provider_id) {
                return Err(InvalidProviderId);
            }
            let UniqueMap(models) = provider.models;
            total_models += models.len();
            if models.len() > MAX_MODELS_PER_PROVIDER || total_models > MAX_MODELS {
                return Err(EntryLimit);
            }

            let mut offerings = BTreeMap::new();
            for (model_id, model) in models {
                if model_id != model.id || !valid_id(&model_id) {
                    return Err(InvalidModelId);
                }
                if model.name.len() > MAX_LABEL_BYTES
                    || model.name.trim().is_empty()
                    || UNSAFE_LABEL.is_match(&model.name)
                {
                    return Err(InvalidLabel);
                }
                if model
                    .canonical_model_id
                    .as_deref()
                    .is_some_and(|hint| !valid_id(hint))
                {
                    return Err(InvalidCanonicalHint);
                }
                offerings.insert(
                    model_id,
                    CommunityModel {
                        label: model.name,
                        canonical_model_id_hint: model.canonical_model_id,
                    },
                );
            }
            index.insert(provider_id, offerings);
        }
        Ok(Self { providers: index })
    }

    /// Get offerings by exact provider ID, keyed by exact model ID.
    pub fn provider_models(&self, provider_id: &str) -> Option<&BTreeMap<String, CommunityModel>> {
        self.providers.get(provider_id)
    }
}

fn valid_id(id: &str) -> bool {
    // v1 has opaque IDs with internal spaces. Do not trim, fold, or split.
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && !id.starts_with(' ')
        && !id.ends_with(' ')
        && id.bytes().all(|b| (b' '..=b'~').contains(&b))
}

// Allow Unicode names but not controls, format characters (including bidi
// controls), or Unicode line/paragraph separators.
static UNSAFE_LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]").expect("constant Unicode classes"));

#[derive(Deserialize)]
struct V1Provider {
    id: String,
    models: UniqueMap<V1Model>,
}

#[derive(Deserialize)]
struct V1Model {
    id: String,
    name: String,
    canonical_model_id: Option<String>,
}

// Deserialize only reviewed fields and reject duplicate offering/provider
// keys rather than letting a JSON map silently pick a winner.
struct UniqueMap<V>(BTreeMap<String, V>);

impl<'de, V: Deserialize<'de>> Deserialize<'de> for UniqueMap<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor<V>(PhantomData<V>);

        impl<'de, V: Deserialize<'de>> de::Visitor<'de> for Visitor<V> {
            type Value = UniqueMap<V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with unique IDs")
            }

            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                let mut map = BTreeMap::new();
                while let Some((id, value)) = access.next_entry()? {
                    if map.insert(id, value).is_some() {
                        return Err(de::Error::custom("duplicate community catalog ID"));
                    }
                }
                Ok(UniqueMap(map))
            }
        }

        deserializer.deserialize_map(Visitor(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn regional_and_hosted_offerings_keep_exact_ids_separate() {
        let index = CommunityIndex::from_v1_json(
            r#"{
                "vendor": {"id":"vendor","models":{
                    "Qx 7":{"id":"Qx 7","name":"Global","canonical_model_id":"lab/qx-7"}
                }},
                "vendor-cn": {"id":"vendor-cn","models":{
                    "Qx 7":{"id":"Qx 7","name":"中国","canonical_model_id":"lab/qx-7"}
                }},
                "hosted": {"id":"hosted","models":{
                    "vendor/qx-7":{"id":"vendor/qx-7","name":"Hosted","canonical_model_id":"lab/qx-7"}
                }}
            }"#
            .as_bytes(),
        )
        .unwrap();

        for (provider, id, label) in [
            ("vendor", "Qx 7", "Global"),
            ("vendor-cn", "Qx 7", "中国"),
            ("hosted", "vendor/qx-7", "Hosted"),
        ] {
            let models = index.provider_models(provider).unwrap();
            assert_eq!(models[id].label, label);
            assert_eq!(
                models[id].canonical_model_id_hint.as_deref(),
                Some("lab/qx-7")
            );
            assert!(!models.contains_key("lab/qx-7"));
            assert!(!models.contains_key("qx 7"));
        }
        assert!(index.provider_models("vendor-CN").is_none());
        assert!(!index
            .provider_models("hosted")
            .unwrap()
            .contains_key("Qx 7"));
    }

    #[test]
    fn ignores_external_configuration_and_capabilities() {
        let index = CommunityIndex::from_v1_json(
            br#"{
                "vendor": {
                    "id":"vendor", "api":"https://untrusted.invalid", "base_url":"file:///etc",
                    "npm":"untrusted", "env":["SECRET"], "key":"untrusted",
                    "headers":{"Authorization":"untrusted"}, "protocol":"responses",
                    "models":{"x":{
                        "id":"x", "name":"Example", "api":"messages", "tool_call":true,
                        "capabilities":{"responses":true}, "headers":{"x-ignore":"\u001b"}
                    }}
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            index,
            CommunityIndex::from_v1_json(
                br#"{"vendor":{"id":"vendor","models":{"x":{"id":"x","name":"Example"}}}}"#
            )
            .unwrap()
        );
    }

    #[test]
    fn rejects_invalid_inputs_without_returning_a_partial_index() {
        use CommunityIndexError::*;

        assert_eq!(
            CommunityIndex::from_v1_json(&vec![b' '; MAX_JSON_BYTES + 1]),
            Err(ByteLimit)
        );
        for (model, error) in [
            (json!({"id":"y","name":"Example"}), InvalidModelId),
            (json!({"id":"x","name":"Example\u{1b}"}), InvalidLabel),
            (json!({"id":"x","name":"Example\u{202e}"}), InvalidLabel),
            (json!({"id":"x","name":"Example\u{2028}"}), InvalidLabel),
            (
                json!({"id":"x","name":"字".repeat(MAX_LABEL_BYTES)}),
                InvalidLabel,
            ),
            (
                json!({"id":"x","name":"Example","canonical_model_id":"lab/x\n"}),
                InvalidCanonicalHint,
            ),
        ] {
            let bytes = serde_json::to_vec(&json!({"vendor":{"id":"vendor","models":{"x":model}}}))
                .unwrap();
            assert_eq!(CommunityIndex::from_v1_json(&bytes), Err(error));
        }
        assert_eq!(
            CommunityIndex::from_v1_json(
                br#"{"p":{"id":"p","models":{"x":{"id":"x","name":"A"},"x":{"id":"x","name":"B"}}}}"#
            ),
            Err(InvalidShape)
        );
    }
}

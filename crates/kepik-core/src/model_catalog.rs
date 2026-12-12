//! Normalization of decoded native model catalog pages.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::provider::{
    is_valid_catalog_model_id, ProviderError, ProviderProtocol, MAX_MODEL_CATALOG_ENTRIES,
};

mod anthropic;
pub mod chatgpt_plan;
pub mod community_index;
pub mod compatibility;
mod google;
pub mod openai_snapshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCatalogPage {
    pub entries: Vec<CatalogModel>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogModel {
    pub id: String,
    pub label: Option<String>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub generation_methods: Option<Vec<String>>,
    /// Only explicit capability values are recorded; an absent key is unknown.
    pub capabilities: BTreeMap<String, bool>,
}

/// Parse one decoded page using the caller-selected provider protocol. The two
/// OpenAI inference protocols share a catalog; presence does not establish
/// support for either inference protocol.
pub fn parse_page(
    protocol: ProviderProtocol,
    body: &Value,
) -> Result<ModelCatalogPage, ProviderError> {
    match protocol {
        ProviderProtocol::OpenAi | ProviderProtocol::OpenAiResponses => parse_openai_page(body),
        ProviderProtocol::Anthropic => anthropic::parse_page(body),
        ProviderProtocol::Gemini => google::parse_page(body),
    }
}

fn parse_openai_page(body: &Value) -> Result<ModelCatalogPage, ProviderError> {
    let data = body.get("data").and_then(Value::as_array).ok_or_else(|| {
        ProviderError::Protocol("OpenAI model catalog is missing a data array".into())
    })?;
    if data.len() > MAX_MODEL_CATALOG_ENTRIES {
        return Err(ProviderError::Protocol(
            "OpenAI model catalog exceeded the entry limit".into(),
        ));
    }
    let mut entries = Vec::with_capacity(data.len());
    let mut seen = HashSet::with_capacity(data.len());
    for entry in data {
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| is_valid_catalog_model_id(id))
            .ok_or_else(|| {
                ProviderError::Protocol("OpenAI model catalog contains an invalid ID".into())
            })?;
        if !seen.insert(id) {
            return Err(ProviderError::Protocol(
                "OpenAI model catalog contains a duplicate ID".into(),
            ));
        }
        entries.push(CatalogModel {
            id: id.to_owned(),
            label: None,
            max_input_tokens: None,
            max_output_tokens: None,
            generation_methods: None,
            capabilities: BTreeMap::new(),
        });
    }
    Ok(ModelCatalogPage {
        entries,
        next_cursor: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn openai_catalog_preserves_opaque_id_without_inferring_metadata() {
        let id = "Qx:7/AbC-0";
        let body = json!({
            "object": "list",
            "data": [{
                "object": "model",
                "id": id,
                "created": 1686935002,
                "owned_by": "fixture",
                "label": "Renamed example",
                "max_output_tokens": 42,
                "capabilities": {"responses": true}
            }]
        });
        let expected = ModelCatalogPage {
            entries: vec![CatalogModel {
                id: id.into(),
                label: None,
                max_input_tokens: None,
                max_output_tokens: None,
                generation_methods: None,
                capabilities: BTreeMap::new(),
            }],
            next_cursor: None,
        };
        for protocol in [ProviderProtocol::OpenAi, ProviderProtocol::OpenAiResponses] {
            assert_eq!(parse_page(protocol, &body).unwrap(), expected);
        }
    }

    #[test]
    fn openai_catalog_requires_array_and_string_ids_but_allows_empty_list() {
        for body in [json!({"data": {}}), json!({"data": [{"id": 7}]})] {
            assert!(matches!(
                parse_page(ProviderProtocol::OpenAi, &body),
                Err(ProviderError::Protocol(_))
            ));
        }
        let empty = parse_page(ProviderProtocol::OpenAi, &json!({"data": []})).unwrap();
        assert!(empty.entries.is_empty());
        assert_eq!(empty.next_cursor, None);
    }

    #[test]
    fn openai_catalog_rejects_invalid_or_overflowing_pages_instead_of_marking_them_complete() {
        for data in [
            vec![json!({"id": "fixture\nhidden"})],
            vec![json!({"id": "Qx"}), json!({"id": "Qx"})],
            vec![json!({"id": "Qx"}); MAX_MODEL_CATALOG_ENTRIES + 1],
        ] {
            let result = parse_page(ProviderProtocol::OpenAiResponses, &json!({"data": data}));
            assert!(matches!(result, Err(ProviderError::Protocol(_))));
        }
    }
}

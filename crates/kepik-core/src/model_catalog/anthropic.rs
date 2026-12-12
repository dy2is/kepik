use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{CatalogModel, ModelCatalogPage};
use crate::provider::{is_valid_catalog_model_id, ProviderError, MAX_MODEL_CATALOG_ENTRIES};

const MAX_LABEL_CHARS: usize = 200;
const MAX_CAPABILITY_NAME_BYTES: usize = 64;
const MAX_CAPABILITIES: usize = 64;

// Claude Models list response: https://platform.claude.com/docs/en/api/models/list
pub(super) fn parse_page(body: &Value) -> Result<ModelCatalogPage, ProviderError> {
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_page("missing or invalid data array"))?;
    // Do not truncate: the provider's cursor would skip the omitted rows.
    if data.len() > MAX_MODEL_CATALOG_ENTRIES {
        return Err(invalid_page("too many model rows"));
    }
    let next_cursor = match body.get("has_more").and_then(Value::as_bool) {
        Some(false) => None,
        Some(true) if !data.is_empty() => {
            let cursor = body
                .get("last_id")
                .and_then(Value::as_str)
                .filter(|cursor| is_valid_catalog_model_id(cursor))
                .ok_or_else(|| invalid_page("missing or invalid last_id for the next page"))?;
            Some(cursor.to_owned())
        }
        Some(true) => return Err(invalid_page("empty page claims to have more models")),
        None => return Err(invalid_page("missing or invalid has_more flag")),
    };

    let mut seen = BTreeSet::new();
    let mut entries = Vec::with_capacity(data.len());
    for item in data {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| is_valid_catalog_model_id(id))
        else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let label = item
            .get("display_name")
            .and_then(Value::as_str)
            .filter(|label| {
                !label.trim().is_empty()
                    && label.chars().count() <= MAX_LABEL_CHARS
                    && !label.chars().any(char::is_control)
            })
            .map(str::to_owned);
        entries.push(CatalogModel {
            id: id.to_owned(),
            label,
            max_input_tokens: positive_limit(item.get("max_input_tokens")),
            max_output_tokens: positive_limit(item.get("max_tokens")),
            generation_methods: None,
            capabilities: explicit_capabilities(item),
        });
    }
    if entries.is_empty() && !data.is_empty() {
        return Err(invalid_page("no valid model IDs in data array"));
    }
    Ok(ModelCatalogPage {
        entries,
        next_cursor,
    })
}

fn invalid_page(reason: &'static str) -> ProviderError {
    ProviderError::Protocol(format!("Claude Models response: {reason}"))
}

fn positive_limit(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64).filter(|limit| *limit > 0)
}

fn explicit_capabilities(item: &Value) -> BTreeMap<String, bool> {
    let Some(capabilities) = item.get("capabilities").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    capabilities
        .iter()
        .filter(|(name, _)| {
            !name.is_empty()
                && name.len() <= MAX_CAPABILITY_NAME_BYTES
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
        .filter_map(|(name, value)| {
            // Missing, null and malformed support declarations are unknown,
            // not unsupported. Nested subfeatures are not top-level flags.
            let supported = value.get("supported").and_then(Value::as_bool)?;
            Some((name.clone(), supported))
        })
        .take(MAX_CAPABILITIES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_explicit_metadata_without_guessing_from_the_id() {
        let page = parse_page(&json!({
            "data": [{
                "id": "future-model-v1",
                "display_name": "Future Model",
                "max_input_tokens": 123456,
                "max_tokens": 12345,
                "capabilities": {
                    "image_input": {"supported": true},
                    "pdf_input": {"supported": false},
                    "thinking": {"supported": true, "types": {"adaptive": {"supported": true}}},
                    "future_feature": {"supported": false},
                    "batch": {"supported": null},
                    "code_execution": {"supported": "false"},
                    "citations": {"details": {"supported": false}},
                    "context_management": false,
                    "structured_outputs": null
                }
            }],
            "has_more": true,
            "last_id": "future-model-v1"
        }))
        .unwrap();
        assert_eq!(page.next_cursor.as_deref(), Some("future-model-v1"));
        assert_eq!(page.entries.len(), 1);
        let model = &page.entries[0];
        assert_eq!(model.id, "future-model-v1");
        assert_eq!(model.label.as_deref(), Some("Future Model"));
        assert_eq!(model.max_input_tokens, Some(123456));
        assert_eq!(model.max_output_tokens, Some(12345));
        assert_eq!(model.generation_methods, None);
        assert_eq!(
            model.capabilities,
            BTreeMap::from([
                ("future_feature".into(), false),
                ("image_input".into(), true),
                ("pdf_input".into(), false),
                ("thinking".into(), true),
            ])
        );
    }

    #[test]
    fn older_and_incomplete_metadata_stays_unknown() {
        let page = parse_page(&json!({
            "data": [
                {"id": "claude-example", "display_name": "Example", "type": "model"},
                {"id": "nullable", "max_input_tokens": null, "max_tokens": null, "capabilities": null},
                {"id": "malformed", "max_input_tokens": 0, "max_tokens": "123", "capabilities": []},
                {"id": "malformed-again", "max_input_tokens": -1, "max_tokens": 1.5}
            ],
            "has_more": false,
            "last_id": "malformed-again"
        }))
        .unwrap();
        assert!(page.next_cursor.is_none());
        assert_eq!(page.entries.len(), 4);
        for model in page.entries {
            assert_eq!(model.max_input_tokens, None);
            assert_eq!(model.max_output_tokens, None);
            assert_eq!(model.generation_methods, None);
            assert!(model.capabilities.is_empty());
        }
    }

    #[test]
    fn validates_ids_and_labels_and_deduplicates_rows() {
        let page = parse_page(&json!({
            "data": [
                {"id": " padded "},
                {"id": "control\nid"},
                {"id": 5},
                {"id": "x".repeat(1000)},
                {"id": "exact-ID", "display_name": "control\nlabel"},
                {"id": "exact-ID", "display_name": "Duplicate"},
                {"id": "second", "display_name": "x".repeat(MAX_LABEL_CHARS + 1)}
            ],
            "has_more": false
        }))
        .unwrap();
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[0].id, "exact-ID");
        assert_eq!(page.entries[1].id, "second");
        assert!(page.entries.iter().all(|entry| entry.label.is_none()));
    }

    #[test]
    fn malformed_pagination_is_not_a_successful_terminal_page() {
        let invalid = [
            json!({"data": "fixture-secret", "has_more": false}),
            json!({"data": [], "last_id": null}),
            json!({"data": [], "has_more": "false"}),
            json!({"data": [], "has_more": true, "last_id": "fixture-secret"}),
            json!({"data": [{"id": "valid"}], "has_more": true}),
            json!({"data": [{"id": "valid"}], "has_more": true, "last_id": null}),
            json!({"data": [{"id": "valid"}], "has_more": true, "last_id": " fixture-secret "}),
            json!({"data": [{"id": "valid"}], "has_more": true, "last_id": "x".repeat(1000)}),
            json!({"data": [{"id": "valid"}], "has_more": true, "last_id": "fixture-secret\n"}),
            json!({"data": [{}], "has_more": false}),
        ];
        for body in invalid {
            match parse_page(&body) {
                Err(ProviderError::Protocol(reason)) => assert!(!reason.contains("fixture-secret")),
                _ => panic!("expected a protocol error"),
            }
        }
        let empty = parse_page(&json!({"data": [], "has_more": false, "last_id": null})).unwrap();
        assert!(empty.entries.is_empty());
        assert!(empty.next_cursor.is_none());
    }

    #[test]
    fn rejects_oversized_pages_instead_of_silently_skipping_rows() {
        let mut data: Vec<_> = (0..MAX_MODEL_CATALOG_ENTRIES)
            .map(|index| json!({"id": format!("model-{index}")}))
            .collect();
        let page = parse_page(&json!({"data": data, "has_more": false})).unwrap();
        assert_eq!(page.entries.len(), MAX_MODEL_CATALOG_ENTRIES);
        data.push(json!({"id": "overflow"}));
        assert!(matches!(
            parse_page(&json!({"data": data, "has_more": true, "last_id": "overflow"})),
            Err(ProviderError::Protocol(_))
        ));
    }
}

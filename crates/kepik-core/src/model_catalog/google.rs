use serde_json::Value;
use std::collections::BTreeMap;

use super::{CatalogModel, ModelCatalogPage};
use crate::provider::{
    is_valid_catalog_model_id, ProviderError, MAX_MODEL_CATALOG_ENTRIES, MAX_MODEL_ID_CHARS,
};

const MAX_DISPLAY_NAME_CHARS: usize = 128;
const MAX_METHODS: usize = 64;
const MAX_METHOD_BYTES: usize = 128;
const MAX_PAGE_TOKEN_BYTES: usize = 4096;

pub(super) fn parse_page(body: &Value) -> Result<ModelCatalogPage, ProviderError> {
    let models = body
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("models"))?;
    if models.len() > MAX_MODEL_CATALOG_ENTRIES {
        return Err(invalid("models"));
    }

    let next_cursor = match body.get("nextPageToken") {
        None => None,
        Some(token) => {
            let token = token
                .as_str()
                .filter(|token| {
                    token.len() <= MAX_PAGE_TOKEN_BYTES
                        && !token.chars().any(char::is_control)
                        && (token.is_empty() || !token.trim().is_empty())
                })
                .ok_or_else(|| invalid("nextPageToken"))?;
            // Google uses an omitted or empty token to indicate the last page.
            (!token.is_empty()).then(|| token.to_owned())
        }
    };

    let entries = models.iter().map(parse_model).collect::<Result<_, _>>()?;
    Ok(ModelCatalogPage {
        entries,
        next_cursor,
    })
}

fn parse_model(model: &Value) -> Result<CatalogModel, ProviderError> {
    let id = model
        .get("name")
        .and_then(Value::as_str)
        .and_then(|name| name.strip_prefix("models/"))
        .filter(|id| id.len() <= MAX_MODEL_ID_CHARS * 4 && is_valid_catalog_model_id(id))
        .ok_or_else(|| invalid("models[].name"))?;

    let label = model
        .get("displayName")
        .map(|value| {
            value
                .as_str()
                .filter(|name| {
                    name.chars().take(MAX_DISPLAY_NAME_CHARS + 1).count() <= MAX_DISPLAY_NAME_CHARS
                })
                .map(str::to_owned)
                .ok_or_else(|| invalid("models[].displayName"))
        })
        .transpose()?;

    let generation_methods = model
        .get("supportedGenerationMethods")
        .map(parse_methods)
        .transpose()?;
    let mut capabilities = BTreeMap::new();
    if let Some(thinking) = model["thinking"].as_bool() {
        capabilities.insert("thinking".into(), thinking);
    }
    if let Some(methods) = &generation_methods {
        // These flags describe native content generation and embedding, not
        // other operations such as counting tokens or generating images.
        capabilities.insert(
            "generation".to_owned(),
            methods.iter().any(|method| {
                matches!(method.as_str(), "generateContent" | "streamGenerateContent")
            }),
        );
        capabilities.insert(
            "embedding".to_owned(),
            methods
                .iter()
                .any(|method| matches!(method.as_str(), "embedContent" | "batchEmbedContents")),
        );
    }

    Ok(CatalogModel {
        id: id.to_owned(),
        label,
        max_input_tokens: token_limit(model, "inputTokenLimit")?,
        max_output_tokens: token_limit(model, "outputTokenLimit")?,
        generation_methods,
        capabilities,
    })
}

fn parse_methods(value: &Value) -> Result<Vec<String>, ProviderError> {
    const FIELD: &str = "models[].supportedGenerationMethods";
    let methods = value
        .as_array()
        .filter(|methods| methods.len() <= MAX_METHODS)
        .ok_or_else(|| invalid(FIELD))?;
    methods
        .iter()
        .map(|value| {
            value
                .as_str()
                .filter(|method| {
                    !method.is_empty()
                        && method.len() <= MAX_METHOD_BYTES
                        && !method.chars().any(|c| c.is_whitespace() || c.is_control())
                })
                .map(str::to_owned)
                .ok_or_else(|| invalid(FIELD))
        })
        .collect()
}

fn token_limit(model: &Value, field: &'static str) -> Result<Option<u64>, ProviderError> {
    model
        .get(field)
        .map(|value| value.as_u64().ok_or_else(|| invalid(field)))
        .transpose()
}

// `field` is always a static parser field name, never provider-supplied data.
fn invalid(field: &'static str) -> ProviderError {
    ProviderError::Protocol(format!("invalid Google model catalog field: {field}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn thinking_is_an_optional_fact_not_a_list_of_levels() {
        for flag in [Some(true), Some(false), None] {
            let mut item = json!({"name":"models/unlisted"});
            if let Some(value) = flag {
                item["thinking"] = json!(value);
            }
            let row = parse_model(&item).unwrap();
            assert_eq!(row.capabilities.get("thinking").copied(), flag);
            assert_eq!(row.capabilities.len(), usize::from(flag.is_some()));
        }
    }

    #[test]
    fn preserves_identity_and_metadata_and_uses_advertised_methods() {
        let page = parse_page(&json!({
            "models": [
                {
                    "name": "models/models/Embed.Looks-Like-One@17",
                    "baseModelId": "not-the-resource-name",
                    "displayName": "Fixture \u{03b1}",
                    "inputTokenLimit": 123_456,
                    "outputTokenLimit": 2_345,
                    "supportedGenerationMethods": ["countTokens", "generateContent", "futureMethod"]
                },
                {
                    "name": "models/Chat-Looks-Like-One",
                    "outputTokenLimit": 0,
                    "supportedGenerationMethods": ["embedContent"]
                }
            ],
            "nextPageToken": "opaque+token/=="
        }))
        .expect("valid Google page");

        assert_eq!(page.next_cursor.as_deref(), Some("opaque+token/=="));
        let generation = &page.entries[0];
        assert_eq!(generation.id, "models/Embed.Looks-Like-One@17");
        assert_eq!(generation.label.as_deref(), Some("Fixture \u{03b1}"));
        assert_eq!(generation.max_input_tokens, Some(123_456));
        assert_eq!(generation.max_output_tokens, Some(2_345));
        assert_eq!(
            generation.generation_methods.as_deref(),
            Some(
                &[
                    "countTokens".to_owned(),
                    "generateContent".to_owned(),
                    "futureMethod".to_owned()
                ][..]
            )
        );
        assert_eq!(generation.capabilities.get("generation"), Some(&true));
        assert_eq!(generation.capabilities.get("embedding"), Some(&false));

        let embedding = &page.entries[1];
        assert_eq!(embedding.max_output_tokens, Some(0));
        assert_eq!(embedding.capabilities.get("generation"), Some(&false));
        assert_eq!(embedding.capabilities.get("embedding"), Some(&true));
    }

    #[test]
    fn distinguishes_absent_metadata_from_explicitly_empty_methods() {
        let page = parse_page(&json!({
            "models": [
                {"name": "models/unknown"},
                {"name": "models/reported-empty", "supportedGenerationMethods": []}
            ],
            "nextPageToken": ""
        }))
        .expect("valid final page");

        assert!(page.next_cursor.is_none());
        assert!(page.entries[0].label.is_none());
        assert!(page.entries[0].max_input_tokens.is_none());
        assert!(page.entries[0].max_output_tokens.is_none());
        assert!(page.entries[0].generation_methods.is_none());
        assert!(page.entries[0].capabilities.is_empty());
        assert_eq!(page.entries[1].generation_methods.as_deref(), Some(&[][..]));
        assert_eq!(page.entries[1].capabilities.get("generation"), Some(&false));
        assert_eq!(page.entries[1].capabilities.get("embedding"), Some(&false));
    }

    #[test]
    fn preserves_continuation_on_an_empty_page() {
        let page = parse_page(&json!({"models": [], "nextPageToken": "next"}))
            .expect("valid empty page with continuation");
        assert!(page.entries.is_empty());
        assert_eq!(page.next_cursor.as_deref(), Some("next"));
    }

    #[test]
    fn rejects_malformed_or_over_budget_pages_without_echoing_provider_data() {
        let oversized_page = vec![json!({"name": "models/fixture"}); MAX_MODEL_CATALOG_ENTRIES + 1];
        for body in [
            json!({"error": {"message": "private response data"}}),
            json!({"models": null}),
            json!({"models": oversized_page}),
            json!({"models": [], "nextPageToken": {"private response data": "secret"}}),
            json!({"models": [], "nextPageToken": "a".repeat(MAX_PAGE_TOKEN_BYTES + 1)}),
            json!({"models": [{"name": "models/valid"}, {"name": "private response data"}]}),
            json!({"models": [{"name": "models/"}]}),
            json!({"models": [{"name": "models/padded "}]}),
            json!({"models": [{"name": "models/control\n"}]}),
            json!({"models": [{"name": "models/valid", "displayName": 7}]}),
            json!({"models": [{"name": "models/valid", "inputTokenLimit": "private response data"}]}),
            json!({"models": [{"name": "models/valid", "outputTokenLimit": -1}]}),
            json!({"models": [{"name": "models/valid", "supportedGenerationMethods": null}]}),
            json!({"models": [{"name": "models/valid", "supportedGenerationMethods": ["embedContent", false]}]}),
            json!({"models": [{"name": "models/valid", "supportedGenerationMethods": vec!["method"; MAX_METHODS + 1]}]}),
        ] {
            let Err(error @ ProviderError::Protocol(_)) = parse_page(&body) else {
                panic!("expected a Google catalog protocol error");
            };
            assert!(!error.to_string().contains("private response data"));
        }
    }
}

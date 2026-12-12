//! Offline decoder for the account-scoped Sign in with ChatGPT model catalog.
//!
//! [Models and inference](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)
//! specifies `models[]`, exact `slug` and `display_name`, and `visibility: "list"`.
//! A decoded picker is not proof of inference availability. The caller must
//! keep it scoped to the selected account and refresh it on account switches.
//! [Preview limitations](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)
//! govern inference separately; this module does not implement that route.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::provider::{is_valid_catalog_model_id, ProviderError, MAX_MODEL_CATALOG_ENTRIES};

const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const MAX_DISPLAY_NAME_CHARS: usize = 200;
const MAX_VISIBILITY_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerModel {
    pub slug: String,
    pub display_name: String,
}

#[derive(Deserialize)]
struct AccountCatalog {
    models: Vec<AccountModel>,
    // Fail closed on hybrid envelopes as well as Platform-only ones.
    #[serde(default, rename = "data", deserialize_with = "reject_platform_data")]
    _platform_data: (),
    // Flatten keeps the wire shape object-only and validates unknown metadata
    // as JSON without interpreting it.
    #[serde(flatten)]
    _metadata: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct AccountModel {
    slug: String,
    visibility: String,
    // The docs only require this label for models shown in the picker.
    #[serde(default, deserialize_with = "present_display_name")]
    display_name: Option<String>,
    #[serde(flatten)]
    _metadata: BTreeMap<String, Value>,
}

fn reject_platform_data<'de, D: Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(serde::de::Error::custom("unexpected Platform data field"))
}

fn present_display_name<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

/// Decode a bounded raw JSON response so duplicate contract keys cannot be
/// hidden by a last-write-wins JSON object. Unknown metadata is not projected.
/// A caller must identify and disambiguate rows by exact slug, not label.
pub fn parse_account_catalog(body: &[u8]) -> Result<Vec<PickerModel>, ProviderError> {
    if body.len() > MAX_CATALOG_BYTES {
        return Err(invalid_catalog("body exceeds the byte limit"));
    }
    let AccountCatalog { models, .. } = serde_json::from_slice(body)
        .map_err(|_| invalid_catalog("invalid account catalog JSON"))?;
    if models.len() > MAX_MODEL_CATALOG_ENTRIES {
        return Err(invalid_catalog("too many model rows"));
    }

    let mut seen_slugs = HashSet::with_capacity(models.len());
    let mut picker = Vec::with_capacity(models.len());
    for model in &models {
        if !is_valid_catalog_model_id(&model.slug)
            || model
                .slug
                .chars()
                .any(|ch| ch.is_whitespace() || unsafe_display_char(ch))
        {
            return Err(invalid_catalog("invalid slug"));
        }
        if !seen_slugs.insert(model.slug.as_str()) {
            return Err(invalid_catalog("duplicate slug"));
        }
        if model.visibility.is_empty()
            || model.visibility.len() > MAX_VISIBILITY_BYTES
            || model
                .visibility
                .chars()
                .any(|ch| ch.is_whitespace() || unsafe_display_char(ch))
        {
            return Err(invalid_catalog("invalid visibility"));
        }
        let label = model.display_name.as_deref();
        if label.is_some_and(|label| {
            label.is_empty()
                || label.trim() != label
                || label.chars().count() > MAX_DISPLAY_NAME_CHARS
                || label.chars().any(unsafe_display_char)
                || label.width() == 0
        }) {
            return Err(invalid_catalog("unsafe display name"));
        }
        if model.visibility != "list" {
            continue;
        }
        let label =
            label.ok_or_else(|| invalid_catalog("missing display name for listed model"))?;
        picker.push(PickerModel {
            slug: model.slug.clone(),
            display_name: label.to_owned(),
        });
    }
    Ok(picker)
}

// Labels are rendered verbatim. Refuse terminal controls, Unicode line
// breaks, bidi formatting, and common invisible spacing/format characters.
fn unsafe_display_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{00ad}'
                | '\u{034f}'
                | '\u{061c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

fn invalid_catalog(reason: &'static str) -> ProviderError {
    // Do not echo an untrusted body, field name, label, or slug in diagnostics.
    ProviderError::Protocol(format!("ChatGPT plan model catalog: {reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn parse(body: Value) -> Result<Vec<PickerModel>, ProviderError> {
        parse_account_catalog(&serde_json::to_vec(&body).unwrap())
    }

    fn listed(slug: &str, label: &str) -> Value {
        json!({"slug": slug, "display_name": label, "visibility": "list"})
    }

    fn assert_rejected(body: &[u8]) {
        match parse_account_catalog(body) {
            Err(ProviderError::Protocol(reason)) => assert!(!reason.contains("fixture-secret")),
            other => panic!("expected a protocol error, got {other:?}"),
        }
    }

    #[test]
    fn preserves_visible_server_order_exact_slugs_and_labels() {
        let result = parse(json!({
            "models": [
                {"slug": "Qx:7/AbC-0", "display_name": "Modèle  β", "visibility": "list",
                 "capabilities": {"tools": true}},
                {"slug": "hidden", "visibility": "hide"},
                {"slug": "not-exactly-list", "visibility": "List"},
                listed("a-Fixture", "模型 β")
            ],
            "new_metadata": {"ignored": true}
        }))
        .unwrap();
        assert_eq!(
            result,
            vec![
                PickerModel {
                    slug: "Qx:7/AbC-0".into(),
                    display_name: "Modèle  β".into(),
                },
                PickerModel {
                    slug: "a-Fixture".into(),
                    display_name: "模型 β".into(),
                },
            ]
        );
        assert!(parse(json!({"models": []})).unwrap().is_empty());
        assert!(
            parse(json!({"models": [{"slug": "hidden", "visibility": "hide"}]}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_wrong_product_ambiguous_keys_and_malformed_rows_atomically() {
        for body in [
            r#"{"object":"list","data":[{"id":"fixture-secret"}]}"#,
            r#"{"models":[],"data":null}"#,
            r#"{"models":[],"models":[{"slug":"fixture-secret"}]}"#,
            r#"{"models":[{"slug":"id","slug":"fixture-secret","visibility":"hide"}]}"#,
            r#"{"models":[{"slug":"id","visibilit\u0079":"list","visibility":"hide"}]}"#,
            r#"{"models":[{"slug":"id","visibility":"list","display_name":"One","display_name":"Two"}]}"#,
            r#"{"models":null}"#,
            r#"[[]]"#,
            r#"{"models":[["id","list","One"]]}"#,
            r#"{"models":[{"id":"fixture-secret","visibility":"list","display_name":"One"}]}"#,
            r#"{"models":[{"slug":"id","display_name":"One","visibility":true}]}"#,
            r#"{"models":[{"slug":"id","display_name":"One","visibility":" list"}]}"#,
            r#"{"models":[{"slug":"id","visibility":"list"}]}"#,
            r#"{"models":[{"slug":"id","visibility":"hide","display_name":null}]}"#,
            r#"{"models":[{"slug":"id","visibility":"list","display_name":"One"},null]}"#,
            r#"{"models":[],"metadata":"\uD800"}"#,
            r#"{"models":[]} {"models":[]}"#,
            r#"{"models":["fixture-secret""#,
        ] {
            assert_rejected(body.as_bytes());
        }
        assert_rejected(b"{\"models\":[\"\xff\"]}");
        assert_rejected(b"{\"models\":[],\"metadata\":\"\xff\"}");
    }

    #[test]
    fn rejects_duplicate_slugs_including_hidden_rows() {
        for rows in [
            vec![listed("id", "One"), listed("id", "One")],
            vec![listed("id", "One"), listed("id", "Two")],
            vec![
                listed("id", "One"),
                json!({"slug": "id", "visibility": "hide"}),
            ],
        ] {
            assert_rejected(&serde_json::to_vec(&json!({"models": rows})).unwrap());
        }
    }

    #[test]
    fn allows_a_shared_label_without_collapsing_distinct_slugs() {
        let picker = parse(json!({"models": [
            listed("Case-Slug", "Shared label"),
            listed("case-slug", "Shared label")
        ]}))
        .unwrap();
        assert_eq!(picker[0].slug, "Case-Slug");
        assert_eq!(picker[1].slug, "case-slug");
        assert_eq!(picker[0].display_name, picker[1].display_name);
    }

    #[test]
    fn rejects_unsafe_or_oversized_fields_without_rewriting_them() {
        for label in [
            "",
            " padded ",
            "fixture-secret\nnext line",
            "fixture-secret\u{1b}[31m",
            "fixture-secret\u{009b}31m",
            "fixture-secret\u{2028}line separator",
            "fixture-secret\u{202e}bidi override",
            "fixture-secret\u{200b}zero width",
            "\u{2800}",
            "\u{fe0f}",
            &"é".repeat(MAX_DISPLAY_NAME_CHARS + 1),
        ] {
            assert_rejected(
                &serde_json::to_vec(&json!({"models": [listed("id", label)]})).unwrap(),
            );
        }
        for slug in [
            "",
            " padded ",
            "two words",
            "fixture-secret\u{2067}",
            "a\nb",
        ] {
            assert_rejected(
                &serde_json::to_vec(&json!({"models": [listed(slug, "One")]})).unwrap(),
            );
        }
    }

    #[test]
    fn rejects_row_and_raw_body_overflow_even_if_no_rows_would_be_shown() {
        let mut rows: Vec<_> = (0..MAX_MODEL_CATALOG_ENTRIES)
            .map(|index| json!({"slug": format!("hidden-{index}"), "visibility": "hide"}))
            .collect();
        assert!(parse(json!({"models": &rows})).unwrap().is_empty());
        rows.push(json!({"slug": "overflow", "visibility": "hide"}));
        assert_rejected(&serde_json::to_vec(&json!({"models": rows})).unwrap());

        let mut body = br#"{"models":[]}"#.to_vec();
        body.resize(MAX_CATALOG_BYTES, b' ');
        assert!(parse_account_catalog(&body).unwrap().is_empty());
        body.push(b' ');
        assert_rejected(&body);
    }
}

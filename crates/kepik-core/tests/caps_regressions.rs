//! Public regression tests for capability evidence and probe classification.

use futures_util::future::BoxFuture;
use kepik_core::caps::{CapabilityStore, CapsOptions, StoreError, View, HEALTH_DOC_SCHEMA};
use kepik_core::probe::{probe_once, ProbeFailureClass, ProbeOutcome, ProbeTransport};
use kepik_core::provider::{
    ChatMessage, FinishReason, ModelEntry, ProviderError, ProviderEvent, ProviderProtocol,
    ProviderStream, RequestOptions, ToolCall,
};
use kepik_core::ScriptedProvider;
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::tempdir;

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn open_store(home: &tempfile::TempDir) -> CapabilityStore {
    CapabilityStore::open(
        home.path(),
        "https://example.invalid",
        CapsOptions::default(),
    )
    .unwrap()
}

#[test]
fn absent_and_failed_probe_results_are_fenced() {
    let home = tempdir().unwrap();
    let store = open_store(&home);
    let doc = json!({
        "schema": HEALTH_DOC_SCHEMA,
        "failed": { "ok": false, "ts": now_ts(), "native_tools": false },
        "missing-ok": { "ts": now_ts(), "native_tools": true },
    });
    std::fs::write(store.file_path(), doc.to_string()).unwrap();
    for model in ["failed", "missing-ok"] {
        assert_eq!(store.view(model), View::Fenced, "{model}");
    }
}

#[test]
fn successful_probe_can_leave_optional_capabilities_unknown() {
    let home = tempdir().unwrap();
    let store = open_store(&home);
    let doc = json!({
        "schema": HEALTH_DOC_SCHEMA,
        "good": { "model": "good", "ok": true, "ts": now_ts(), "future_field": { "value": true } },
    });
    std::fs::write(store.file_path(), doc.to_string()).unwrap();
    let View::Measured(profile) = store.view("good") else {
        panic!("a successful fresh probe remains measured without optional capabilities");
    };
    assert_eq!(profile.native_tools, None);
    assert_eq!(profile.vision, None);
    assert_eq!(profile.py_repl, None);
    assert_eq!(profile.context_length, None);
    assert_eq!(profile.max_output_tokens, None);
}

#[test]
fn quarantine_marks_refuse_non_object_rows_without_writing() {
    let home = tempdir().unwrap();
    let store = open_store(&home);
    let doc = json!({
        "schema": HEALTH_DOC_SCHEMA,
        "null-row": null,
        "array-row": [1, 2, 3],
        "string-row": "not a profile",
    });
    let bytes = serde_json::to_vec(&doc).unwrap();
    std::fs::write(store.file_path(), &bytes).unwrap();
    for model in ["null-row", "array-row", "string-row"] {
        assert_eq!(store.view(model), View::Fenced, "{model}");
        assert!(
            matches!(store.set_suspected(model, now_ts()), Err(StoreError::MissingProfile(id)) if id == model)
        );
        assert!(
            matches!(store.clear_suspected(model), Err(StoreError::MissingProfile(id)) if id == model)
        );
    }
    assert_eq!(std::fs::read(store.file_path()).unwrap(), bytes);
}

struct ProbeScript(ScriptedProvider);

impl ProbeTransport for ProbeScript {
    fn resolved_protocol(&self, _model: &str) -> Result<ProviderProtocol, ProviderError> {
        Ok(ProviderProtocol::Anthropic)
    }

    fn stream_chat<'a>(
        &'a self,
        _protocol: ProviderProtocol,
        model: String,
        messages: Vec<ChatMessage>,
        _options: &'a RequestOptions,
    ) -> BoxFuture<'a, Result<ProviderStream, ProviderError>> {
        Box::pin(async move { self.0.stream(model, messages) })
    }
}

fn marker_script() -> ProbeScript {
    ProbeScript(ScriptedProvider::new(
        ProviderProtocol::Anthropic,
        [vec![
            Ok(ProviderEvent::Text("KEPIK-OK".into())),
            Ok(ProviderEvent::ToolCall(ToolCall {
                id: "call-1".into(),
                name: "not-echo".into(),
                arguments: json!({"text": "ping"}),
                provider_index: 0,
                args_repaired: false,
                error: None,
                provider_id: None,
            })),
            Ok(ProviderEvent::Finish(FinishReason::Stop)),
        ]],
    ))
}

#[tokio::test]
async fn an_undeclared_tool_call_does_not_prove_echo_support() {
    let client = marker_script();
    let ProbeOutcome::Measured(profile) = probe_once(&client, "test-model", &[]).await else {
        panic!("the marker must yield a measured result");
    };
    assert_eq!(profile.native_tools, Some(false));
    assert_eq!(client.0.requests().len(), 1);
}

#[tokio::test]
async fn missing_catalog_limits_have_no_provenance() {
    let empty_entry = ModelEntry {
        id: "test-model".into(),
        context_length: None,
        max_input_tokens: None,
        max_output_tokens: None,
    };
    let zero_entry = ModelEntry {
        id: "test-model".into(),
        context_length: Some(0),
        max_input_tokens: Some(0),
        max_output_tokens: Some(0),
    };
    let catalogs: [&[ModelEntry]; 3] = [
        &[],
        std::slice::from_ref(&empty_entry),
        std::slice::from_ref(&zero_entry),
    ];
    for catalog in catalogs {
        let client = marker_script();
        let ProbeOutcome::Measured(profile) = probe_once(&client, "test-model", catalog).await
        else {
            panic!("the marker must yield a measured result");
        };
        assert_eq!(profile.context_length, None);
        assert_eq!(profile.max_output_tokens, None);
        assert_eq!(profile.limits_source, None);
        assert_eq!(client.0.requests().len(), 1);
    }
}

#[tokio::test]
async fn probe_uses_the_stricter_published_input_bound_without_inventing_output() {
    for (context_length, max_output_tokens) in [(None, None), (Some(131072), Some(4096))] {
        let entry = ModelEntry {
            id: "test-model".into(),
            context_length,
            max_input_tokens: Some(8192),
            max_output_tokens,
        };
        let client = marker_script();
        let ProbeOutcome::Measured(profile) = probe_once(&client, "test-model", &[entry]).await
        else {
            panic!("the marker must yield a measured result");
        };
        assert_eq!(profile.context_length, Some(8192));
        assert_eq!(profile.max_output_tokens, max_output_tokens);
        assert_eq!(profile.limits_source.as_deref(), Some("provider catalog"));
        assert_eq!(client.0.requests().len(), 1);
    }
}

#[test]
fn only_transient_http_statuses_feed_probe_backoff() {
    for (status, expected) in [
        (307, false),
        (400, false),
        (401, false),
        (403, false),
        (404, false),
        (408, false),
        (429, true),
        (500, true),
        (503, true),
        (599, true),
    ] {
        let class = ProbeFailureClass::from_provider_error(&ProviderError::Http {
            retry_after: None,
            status,
            body: "scripted response".into(),
        });
        assert_eq!(class, ProbeFailureClass::Http { status });
        assert_eq!(class.feeds_probe_failure(), expected, "HTTP {status}");
    }
}

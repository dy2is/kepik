//! Focused provider-catalog and connection backpressure regressions for w34.
//!
//! The catalog cases exercise `/v1/models` through the public daemon RPC and
//! a local HTTP fixture: malformed/empty/duplicate/oversized catalogs must
//! fall back safely, HTTP diagnostics must not disclose secrets, and failure
//! results must not be cached. The outbox's deterministic slow-consumer,
//! deadline, and independent-connection cases live beside its private primitive
//! in `connection.rs` unit tests.

use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::RpcRequest;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;

struct CatalogServer {
    base_url: String,
    hits: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for CatalogServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl CatalogServer {
    async fn start(
        status: &'static str,
        declared_length: usize,
        body: impl Into<Arc<[u8]>>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let body = body.into();
        let task = {
            let hits = hits.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let hits = hits.clone();
                    let body = body.clone();
                    tokio::spawn(async move {
                        let mut request = Vec::new();
                        let mut chunk = [0_u8; 1024];
                        loop {
                            let Ok(read) = socket.read(&mut chunk).await else {
                                return;
                            };
                            if read == 0 {
                                return;
                            }
                            request.extend_from_slice(&chunk[..read]);
                            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                                break;
                            }
                        }
                        hits.fetch_add(1, Ordering::SeqCst);
                        let header = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {declared_length}\r\nConnection: close\r\n\r\n"
                        );
                        if socket.write_all(header.as_bytes()).await.is_err() {
                            return;
                        }
                        // The oversized fixture deliberately advertises a
                        // body above the provider cap without sending it; the
                        // client should reject from Content-Length alone.
                        if body.len() == declared_length {
                            let _ = socket.write_all(&body).await;
                        }
                        let _ = socket.shutdown().await;
                    });
                }
            })
        };
        Self {
            base_url: format!("http://{address}/v1"),
            hits,
            task,
        }
    }
}

fn daemon_with_provider(state: &TempDir, provider: &CatalogServer, key: &str) -> Daemon {
    std::fs::write(
        state.path().join("settings.json"),
        json!({
            "KEPIK_BASE_URL": provider.base_url,
            "KEPIK_API_KEY": key,
        })
        .to_string(),
    )
    .unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config.provider_base_url = provider.base_url.clone();
    config.provider_api_key = key.to_owned();
    Daemon::new(config).unwrap()
}

async fn models(daemon: &Daemon) -> Value {
    daemon
        .handle_request(RpcRequest::new("catalog-test", "models", json!({})))
        .await
        .result
        .expect("models RPC should return its fallback result")
}

fn model_ids(result: &Value) -> Vec<String> {
    result["models"]
        .as_array()
        .expect("models array")
        .iter()
        .map(|model| model["id"].as_str().expect("model id").to_owned())
        .collect()
}

fn parseable_json(value: Value) -> Arc<[u8]> {
    value.to_string().into_bytes().into()
}

#[tokio::test]
async fn malformed_and_empty_catalogs_fall_back_without_caching_failures() {
    let state = tempfile::tempdir().unwrap();
    let malformed = CatalogServer::start("200 OK", 8, Arc::<[u8]>::from(&b"{\"data\":"[..])).await;
    let daemon = daemon_with_provider(&state, &malformed, "malformed-test-key");
    for _ in 0..2 {
        let result = models(&daemon).await;
        assert_eq!(result["source"], "session_metadata");
        assert_eq!(result["network_probed"], true);
        assert_eq!(result["detail"], "provider catalog response was invalid");
    }
    assert_eq!(malformed.hits.load(Ordering::SeqCst), 2);

    let empty_state = tempfile::tempdir().unwrap();
    let empty = CatalogServer::start(
        "200 OK",
        parseable_json(json!({"data": [{"id": ""}, {"id": "  "}, {"id": "\n"}]})).len(),
        parseable_json(json!({"data": [{"id": ""}, {"id": "  "}, {"id": "\n"}]})),
    )
    .await;
    let daemon = daemon_with_provider(&empty_state, &empty, "empty-test-key");
    for _ in 0..2 {
        let result = models(&daemon).await;
        assert_eq!(result["source"], "session_metadata");
        assert_eq!(result["network_probed"], true);
        assert_eq!(
            result["detail"],
            "provider catalog returned no usable model"
        );
        assert!(
            !model_ids(&result).is_empty(),
            "known default model remains available"
        );
    }
    assert_eq!(empty.hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn duplicate_and_empty_ids_are_filtered_from_provider_catalog() {
    let state = tempfile::tempdir().unwrap();
    let body = parseable_json(json!({
        "data": [
            {"id": ""},
            {"id": "duplicate-model"},
            {"id": "duplicate-model"},
            {"id": " spaced "},
            {"id": "line\nbreak"},
        ]
    }));
    let provider = CatalogServer::start("200 OK", body.len(), body).await;
    let daemon = daemon_with_provider(&state, &provider, "duplicate-test-key");
    let result = models(&daemon).await;
    assert_eq!(result["source"], "provider");
    assert_eq!(result["network_probed"], true);
    assert_eq!(
        model_ids(&result)
            .iter()
            .filter(|id| *id == "duplicate-model")
            .count(),
        1
    );
    assert!(!model_ids(&result)
        .iter()
        .any(|id| id.is_empty() || id.contains('\n')));
}

#[tokio::test]
async fn oversized_catalog_is_rejected_before_body_consumption() {
    let state = tempfile::tempdir().unwrap();
    let declared_length = MAX_CATALOG_BYTES + 1;
    let provider = CatalogServer::start("200 OK", declared_length, Arc::<[u8]>::from([])).await;
    let daemon = daemon_with_provider(&state, &provider, "oversize-test-key");
    let result = models(&daemon).await;
    assert_eq!(result["source"], "session_metadata");
    assert_eq!(result["network_probed"], true);
    assert_eq!(result["detail"], "provider catalog response was invalid");
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_huge_provider_catalog_is_published_bounded_deduplicated_and_cached() {
    let state = tempfile::tempdir().unwrap();
    let listed: Vec<Value> = (0..1000)
        .map(|index| json!({"id": format!("model-{index:04}")}))
        .collect();
    let body = parseable_json(json!({"data": listed}));
    let provider = CatalogServer::start("200 OK", body.len(), body).await;
    let daemon = daemon_with_provider(&state, &provider, "huge-test-key");

    let result = models(&daemon).await;
    assert_eq!(result["source"], "provider");
    assert_eq!(result["network_probed"], true);
    let ids = model_ids(&result);
    // The daemon never publishes a list longer than the terminal client keeps:
    // the extra entries would be dropped by the client while the daemon still
    // claimed to have published them.
    assert!(
        ids.len() <= 512,
        "the daemon published {} catalog entries",
        ids.len()
    );
    // The provider parser bounds the catalog before the daemon does.
    assert!(ids.iter().any(|id| id == "model-0499"));
    assert!(!ids.iter().any(|id| id == "model-0500"));
    // The published list is deduplicated and keeps the provider order.
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(
        unique.len(),
        ids.len(),
        "the published catalog has duplicates"
    );

    // A huge catalog is still a successful catalog: it is cached, so the
    // second call does not probe the provider again.
    let cached = models(&daemon).await;
    assert_eq!(cached["source"], "provider");
    assert_eq!(cached["network_probed"], false);
    assert_eq!(cached["cached"], true);
    assert_eq!(model_ids(&cached), ids);
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn non_success_catalog_diagnostics_never_echo_provider_secrets() {
    let state = tempfile::tempdir().unwrap();
    let key = "sk-catalog-fixture-secret-1234567890";
    let body = format!(
        "{{\"error\":\"Authorization: Bearer {key}; api_key={key}; sk-provider-body-secret-1234567890\"}}"
    )
    .into_bytes();
    let provider = CatalogServer::start("401 Unauthorized", body.len(), body).await;
    let daemon = daemon_with_provider(&state, &provider, key);
    let result = models(&daemon).await;
    assert_eq!(result["source"], "session_metadata");
    assert_eq!(result["network_probed"], true);
    assert_eq!(
        result["detail"],
        "provider catalog request failed: HTTP 401"
    );
    let rendered = result.to_string();
    assert!(!rendered.contains(key));
    assert!(!rendered.contains("sk-provider-body-secret-1234567890"));
    assert!(!rendered.contains(&provider.base_url));
}

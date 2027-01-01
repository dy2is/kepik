use super::{
    validate_endpoint, ProviderClient, ProviderError, ProviderProtocol, MAX_MODEL_CATALOG_BYTES,
    MAX_MODEL_CATALOG_ENTRIES, MODEL_CATALOG_TIMEOUT,
};
use crate::model_catalog::{parse_page, CatalogModel, ModelCatalogPage};
use futures_util::StreamExt;
use reqwest::{header::HeaderValue, RequestBuilder, Url};
use serde_json::Value;
use std::collections::HashSet;
use tokio::time::{timeout_at, Instant};

// Pin the API version that exposes native model metadata. Do not retry with
// the older Messages API version if a server rejects this one.
const ANTHROPIC_MODELS_VERSION: &str = "2026-10-21";
const MAX_REQUEST_CURSOR_BYTES: usize = 4096;
const MAX_NATIVE_CATALOG_PAGES: usize = 32;

impl ProviderClient {
    /// Collect a complete native catalog for this client's bound route.
    ///
    /// Entries are returned in provider order only after a terminal page.
    /// Catalog membership does not establish inference eligibility.
    pub async fn list_native_models(&self) -> Result<Vec<CatalogModel>, ProviderError> {
        let deadline = Instant::now() + MODEL_CATALOG_TIMEOUT;
        let mut entries = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut seen_cursors = HashSet::new();
        let mut cursor = None;

        for _ in 0..MAX_NATIVE_CATALOG_PAGES {
            let page = timeout_at(deadline, self.list_native_model_page(cursor.as_deref()))
                .await
                .map_err(|_| catalog_timeout_error())??;
            if page.entries.len() > MAX_MODEL_CATALOG_ENTRIES - entries.len() {
                return Err(ProviderError::Protocol(
                    "native model catalog exceeded the total entry limit".into(),
                ));
            }
            for entry in page.entries {
                if !seen_ids.insert(entry.id.clone()) {
                    return Err(ProviderError::Protocol(
                        "native model catalog contains a duplicate ID".into(),
                    ));
                }
                entries.push(entry);
            }
            // Timeout cannot interrupt synchronous parsing and validation.
            if Instant::now() >= deadline {
                return Err(catalog_timeout_error());
            }
            let Some(next_cursor) = page.next_cursor else {
                return Ok(entries);
            };
            if !seen_cursors.insert(next_cursor.clone()) {
                return Err(ProviderError::Protocol(
                    "native model catalog repeated a cursor".into(),
                ));
            }
            cursor = Some(next_cursor);
        }
        Err(ProviderError::Protocol(
            "native model catalog exceeded the page limit".into(),
        ))
    }

    /// Fetch one native model catalog page using the explicitly bound protocol.
    ///
    /// The caller selects and validates the vendor origin and supplies the key.
    /// Cursors are opaque values for that same origin and protocol; OpenAI's
    /// list endpoint does not support a cursor.
    pub async fn list_native_model_page(
        &self,
        cursor: Option<&str>,
    ) -> Result<ModelCatalogPage, ProviderError> {
        let (protocol, request) = self.native_model_page_request(cursor)?;
        let response = request.send().await.map_err(ProviderError::transport)?;
        let status = response.status();
        if !status.is_success() {
            // Do not read or expose vendor diagnostics, which can echo an
            // arbitrary API key or an opaque cursor.
            return Err(ProviderError::Http {
                retry_after: None,
                status: status.as_u16(),
                body: "native model catalog request failed".into(),
            });
        }

        if response
            .content_length()
            .is_some_and(|length| length > MAX_MODEL_CATALOG_BYTES as u64)
        {
            return Err(catalog_size_error());
        }
        let mut body = Vec::new();
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(ProviderError::transport)?;
            if chunk.len() > MAX_MODEL_CATALOG_BYTES - body.len() {
                return Err(catalog_size_error());
            }
            body.extend_from_slice(&chunk);
        }
        let json = serde_json::from_slice::<Value>(&body)
            .map_err(|_| ProviderError::Protocol("model catalog response is not JSON".into()))?;
        let page = parse_page(protocol, &json)?;
        // Check the decoded fields, including any cursor sent on the next GET.
        let fields = page.entries.iter().flat_map(|model| {
            std::iter::once(&model.id)
                .chain(&model.label)
                .chain(model.generation_methods.iter().flatten())
                .chain(model.capabilities.keys())
        });
        super::check_catalog_strings(fields.chain(&page.next_cursor), &self.api_key)?;
        // The Anthropic parser can skip invalid or duplicate rows. Do not let
        // a lossy page pass as complete (or hide a conflicting exact ID).
        if protocol == ProviderProtocol::Anthropic
            && json["data"]
                .as_array()
                .is_some_and(|rows| rows.len() != page.entries.len())
        {
            return Err(ProviderError::Protocol(
                "native model catalog contains an invalid or duplicate ID".into(),
            ));
        }
        Ok(page)
    }

    fn native_model_page_request(
        &self,
        cursor: Option<&str>,
    ) -> Result<(ProviderProtocol, RequestBuilder), ProviderError> {
        let protocol = self.protocol.ok_or_else(|| {
            ProviderError::Configuration(
                "native model catalog requires an explicit protocol".into(),
            )
        })?;
        validate_endpoint(&self.base_url, &self.api_key)?;
        let origin_error = || {
            ProviderError::Configuration(
                "native model catalog requires a provider origin without a path, query, or fragment"
                    .into(),
            )
        };
        let mut url = Url::parse(&self.base_url).map_err(|_| origin_error())?;
        if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
            return Err(origin_error());
        }
        if self.api_key.trim().is_empty() {
            return Err(ProviderError::Configuration(
                "native model catalog requires a provider API key".into(),
            ));
        }

        let (path, cursor_param) = match protocol {
            ProviderProtocol::OpenAi | ProviderProtocol::OpenAiResponses => ("/v1/models", None),
            ProviderProtocol::Anthropic => ("/v1/models", Some("after_id")),
            ProviderProtocol::Gemini => ("/v1beta/models", Some("pageToken")),
        };
        url.set_path(path);
        if let Some(cursor) = cursor {
            let param = cursor_param.ok_or_else(|| {
                ProviderError::Configuration("OpenAI model catalog does not accept a cursor".into())
            })?;
            if cursor.is_empty()
                || cursor.len() > MAX_REQUEST_CURSOR_BYTES
                || cursor.chars().any(char::is_control)
            {
                return Err(ProviderError::Configuration(
                    "native model catalog cursor is invalid".into(),
                ));
            }
            url.query_pairs_mut().append_pair(param, cursor);
        }

        let request = self.client.get(url).timeout(MODEL_CATALOG_TIMEOUT);
        let request = match protocol {
            ProviderProtocol::OpenAi | ProviderProtocol::OpenAiResponses => {
                request.bearer_auth(&self.api_key)
            }
            ProviderProtocol::Anthropic | ProviderProtocol::Gemini => {
                let mut key = HeaderValue::from_str(&self.api_key).map_err(|_| {
                    ProviderError::Configuration("provider API key is not a valid header".into())
                })?;
                key.set_sensitive(true);
                if protocol == ProviderProtocol::Anthropic {
                    request
                        .header("x-api-key", key)
                        .header("anthropic-version", ANTHROPIC_MODELS_VERSION)
                } else {
                    request.header("x-goog-api-key", key)
                }
            }
        };
        Ok((protocol, request))
    }
}

fn catalog_size_error() -> ProviderError {
    ProviderError::Protocol("model catalog response exceeded size limit".into())
}

fn catalog_timeout_error() -> ProviderError {
    ProviderError::Stall {
        phase: "native model catalog collection",
        seconds: MODEL_CATALOG_TIMEOUT.as_secs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::{header::AUTHORIZATION, Method};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    const ORIGIN: &str = "http://127.0.0.1:1";
    const KEY: &str = "fixture-key";
    const CURSOR: &str = "next/+?&= #%☃";
    const ENCODED_CURSOR: &str = "next%2F%2B%3F%26%3D+%23%25%E2%98%83";

    async fn catalog_fixture(
        protocol: ProviderProtocol,
        pages: Vec<(String, &'static str, Value)>,
    ) -> (ProviderClient, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for (target, status, body) in pages {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await.unwrap());
                }
                let head = String::from_utf8(head).unwrap();
                assert_eq!(
                    head.lines().next().unwrap(),
                    format!("GET {target} HTTP/1.1")
                );
                let body = body.to_string();
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (ProviderClient::with_protocol(origin, KEY, protocol), server)
    }

    #[tokio::test]
    async fn native_catalog_rejects_credential_echoes_before_returning_a_page() {
        for body in [
            json!({"models":[{"name": format!("models/{KEY}")}]}),
            json!({"models":[{"name":"models/model", "displayName":format!("Model {KEY}")}]}),
            json!({"models":[{"name":"models/model", "supportedGenerationMethods":[KEY]}]}),
            json!({"models":[], "nextPageToken":KEY}),
        ] {
            let (client, server) = catalog_fixture(
                ProviderProtocol::Gemini,
                vec![("/v1beta/models".into(), "200 OK", body)],
            )
            .await;
            let result = client.list_native_model_page(None).await;
            server.await.unwrap();
            assert!(matches!(result, Err(ProviderError::Protocol(ref message))
                if message.contains("withheld") && !message.contains(KEY)));
        }
    }

    #[tokio::test]
    async fn native_catalog_follows_opaque_cursors_through_empty_pages() {
        let label = "  Opaque / α +  ";
        let (client, server) = catalog_fixture(
            ProviderProtocol::Gemini,
            vec![
                (
                    "/v1beta/models".into(),
                    "200 OK",
                    json!({
                        "models": [{"name": "models/Qx:7/AbC-0", "displayName": label}],
                        "nextPageToken": CURSOR
                    }),
                ),
                (
                    format!("/v1beta/models?pageToken={ENCODED_CURSOR}"),
                    "200 OK",
                    json!({"models": [], "nextPageToken": "last"}),
                ),
                (
                    "/v1beta/models?pageToken=last".into(),
                    "200 OK",
                    json!({"models": [{"name": "models/Qx:7/abc-0"}], "nextPageToken": ""}),
                ),
            ],
        )
        .await;

        let entries = client.list_native_models().await.unwrap();
        server.await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "Qx:7/AbC-0");
        assert_eq!(entries[0].label.as_deref(), Some(label));
        assert!(entries[0].capabilities.is_empty());
        assert_eq!(entries[1].id, "Qx:7/abc-0");
    }

    #[tokio::test]
    async fn native_catalog_rejects_repeat_duplicate_and_failure_after_first_page() {
        for (status, body, expected) in [
            (
                "200 OK",
                json!({"models": [], "nextPageToken": CURSOR}),
                "provider protocol error: native model catalog repeated a cursor",
            ),
            (
                "200 OK",
                json!({"models": [{"name": "models/Exact", "displayName": "Conflict"}]}),
                "provider protocol error: native model catalog contains a duplicate ID",
            ),
            (
                "503 Service Unavailable",
                json!({"diagnostic": CURSOR}),
                "provider HTTP 503: native model catalog request failed",
            ),
        ] {
            let (client, server) = catalog_fixture(
                ProviderProtocol::Gemini,
                vec![
                    (
                        "/v1beta/models".into(),
                        "200 OK",
                        json!({"models": [{"name": "models/Exact"}], "nextPageToken": CURSOR}),
                    ),
                    (
                        format!("/v1beta/models?pageToken={ENCODED_CURSOR}"),
                        status,
                        body,
                    ),
                ],
            )
            .await;

            assert_eq!(
                client.list_native_models().await.unwrap_err().to_string(),
                expected
            );
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn native_catalog_rejects_rows_the_anthropic_parser_would_drop() {
        for row in [json!({"id": "Exact"}), json!({"id": " invalid "})] {
            let (client, server) = catalog_fixture(
                ProviderProtocol::Anthropic,
                vec![(
                    "/v1/models".into(),
                    "200 OK",
                    json!({"data": [{"id": "Exact"}, row], "has_more": false}),
                )],
            )
            .await;

            assert!(matches!(
                client.list_native_models().await,
                Err(ProviderError::Protocol(reason))
                    if reason == "native model catalog contains an invalid or duplicate ID"
            ));
            server.await.unwrap();
        }
    }

    #[test]
    fn native_request_paths_auth_and_pagination_are_protocol_specific() {
        for (protocol, path, auth, auth_value, cursor_param, version) in [
            (
                ProviderProtocol::OpenAi,
                "/v1/models",
                "authorization",
                "Bearer fixture-key",
                None,
                None,
            ),
            (
                ProviderProtocol::OpenAiResponses,
                "/v1/models",
                "authorization",
                "Bearer fixture-key",
                None,
                None,
            ),
            (
                ProviderProtocol::Gemini,
                "/v1beta/models",
                "x-goog-api-key",
                KEY,
                Some("pageToken"),
                None,
            ),
            (
                ProviderProtocol::Anthropic,
                "/v1/models",
                "x-api-key",
                KEY,
                Some("after_id"),
                Some("2026-10-21"),
            ),
        ] {
            let client = ProviderClient::with_protocol(ORIGIN, KEY, protocol);
            let (bound, builder) = client
                .native_model_page_request(cursor_param.map(|_| CURSOR))
                .unwrap();
            let request = builder.build().unwrap();
            assert_eq!(bound, protocol);
            assert_eq!(request.method(), Method::GET);
            assert_eq!(request.url().path(), path);
            let expected_query = cursor_param.map(|param| format!("{param}={ENCODED_CURSOR}"));
            assert_eq!(request.url().query(), expected_query.as_deref());
            assert_eq!(request.timeout(), Some(&MODEL_CATALOG_TIMEOUT));
            assert!(request.body().is_none());
            let headers = request.headers();
            assert_eq!(headers[auth], auth_value);
            for name in [AUTHORIZATION.as_str(), "x-api-key", "x-goog-api-key"] {
                assert_eq!(headers.contains_key(name), name == auth);
            }
            assert_eq!(
                headers
                    .get("anthropic-version")
                    .map(|value| value.to_str().unwrap()),
                version
            );
            if cursor_param.is_none() {
                assert!(matches!(
                    client.native_model_page_request(Some(CURSOR)),
                    Err(ProviderError::Configuration(_))
                ));
            }
        }
    }

    #[test]
    fn native_request_refuses_unbound_protocol_and_non_origin_endpoints() {
        let unbound = ProviderClient::new(ORIGIN, KEY);
        assert!(matches!(
            unbound.native_model_page_request(None),
            Err(ProviderError::Configuration(_))
        ));
        for base in [
            "http://user:password@127.0.0.1:1",
            "http://127.0.0.1:1/prefix",
            "http://127.0.0.1:1/?key=fixture",
            "http://127.0.0.1:1/#fragment",
        ] {
            let client = ProviderClient::with_protocol(base, KEY, ProviderProtocol::Gemini);
            assert!(matches!(
                client.native_model_page_request(None),
                Err(ProviderError::Configuration(_))
            ));
        }
    }

    #[test]
    fn native_request_rejects_unusable_cursors_before_transport() {
        let client = ProviderClient::with_protocol(ORIGIN, KEY, ProviderProtocol::Gemini);
        let oversized = "x".repeat(MAX_REQUEST_CURSOR_BYTES + 1);
        for cursor in ["", "contains\ncontrol", oversized.as_str()] {
            assert!(matches!(
                client.native_model_page_request(Some(cursor)),
                Err(ProviderError::Configuration(_))
            ));
        }
    }

    #[tokio::test]
    async fn anthropic_catalog_does_not_follow_redirects_or_retry_version_rejections() {
        for (code, status_and_headers) in [
            (
                307,
                "307 Temporary Redirect\r\nLocation: /v1/models?redirected=1",
            ),
            (400, "400 Bad Request"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await.unwrap());
                }
                // Close the listener before replying, so an unintended second
                // request fails rather than waiting for a second response.
                drop(listener);
                let response = format!(
                    "HTTP/1.1 {status_and_headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{KEY}",
                    KEY.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                String::from_utf8(head).unwrap()
            });

            let client = ProviderClient::with_protocol(origin, KEY, ProviderProtocol::Anthropic);
            assert!(matches!(
                client.list_native_model_page(None).await,
                Err(ProviderError::Http {status, body, ..})
                    if status == code && body == "native model catalog request failed"
            ));
            let head = server.await.unwrap().to_ascii_lowercase();
            assert!(head.starts_with("get /v1/models http/1.1\r\n"));
            assert!(head.contains("\r\nx-api-key: fixture-key\r\n"));
            assert!(head.contains("\r\nanthropic-version: 2026-10-21\r\n"));
            assert!(!head.contains("\r\nauthorization:"));
        }
    }
}

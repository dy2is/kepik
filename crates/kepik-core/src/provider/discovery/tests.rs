use super::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn server(responses: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for response in responses {
            let (mut socket, _) = timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut request = vec![0; 8192];
            let mut n = 0;
            loop {
                let read = socket.read(&mut request[n..]).await.unwrap();
                assert_ne!(read, 0);
                n += read;
                let data = String::from_utf8_lossy(&request[..n]);
                if let Some((headers, body)) = data.split_once("\r\n\r\n") {
                    let len = headers
                        .lines()
                        .find_map(|s| s.strip_prefix("content-length: "))
                        .unwrap_or("0")
                        .parse::<usize>()
                        .unwrap();
                    if body.len() >= len {
                        requests.push(data.to_string());
                        break;
                    }
                }
            }
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    (format!("http://{addr}"), server)
}

fn ok(data: Value) -> String {
    let body = data.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn discovery_preserves_unknowns_and_does_not_infer_features_from_names() {
    let describe = |v| {
        describe(
            "vision-audio-1m",
            &v,
            "fake-private",
            CatalogSource::Standard,
        )
    };
    assert_eq!(
        describe(json!({
            "context_length":true, "max_output_tokens":"1234", "max_input_tokens":0,
            "supports_video":"yes", "input_modalities": [], "label":"Echo fake-private",
            "description":"fake-private", "pricing":{"secret":"fake-private"}
        })),
        json!({"id":"vision-audio-1m"})
    );
    let entry = describe(json!({
        "name":"For developers", "architecture":{"input_modalities":["text","image","audio","video","file"],"output_modalities":["text","image"]},
        "supported_parameters":["tools","reasoning_effort","structured_outputs"],"top_provider":{"context_length":123456,"max_completion_tokens":8000}
    }));
    assert_eq!(entry["context_length"], 123456);
    assert_eq!(entry["max_output_tokens"], 8000);
    assert_eq!(entry["label"], "For developers");
    for flag in [
        "vision",
        "video",
        "audio",
        "tools",
        "reasoning",
        "structured_output",
    ] {
        assert_eq!(entry[flag], true, "{flag}");
    }
    let entry = describe(
        json!({"input_modalities":["text"],"output_modalities":["image"], "inputTokenLimit":777,"outputTokenLimit":55}),
    );
    assert_eq!(entry["vision"], false);
    assert_eq!(entry["video"], false);
    assert_eq!(entry["chat"], false);
    assert_eq!(entry["max_input_tokens"], 777);
    assert_eq!(entry["max_output_tokens"], 55);
    assert!(entry["context_length"].is_null());
    let entry = describe(
        json!({"model_info":{"supports_vision":true,"supports_function_calling":false}, "max_model_len":32222}),
    );
    assert_eq!(entry["vision"], true);
    assert_eq!(entry["tools"], false);
    assert_eq!(entry["context_length"], 32222);
}

#[tokio::test]
async fn discovery_keeps_one_exact_origin_and_prefix_across_pages_and_chat() {
    let (base, server) = server(vec![
        ok(json!({"data":[{"id":"a"},{"id":"b"}],"next_cursor":"x&y"})),
        ok(json!({"data":[{"id":"a"},{"id":"c"}],"has_more":true,"last_id":"c"})),
        ok(json!({"data":[{"id":"d"}]})),
    ])
    .await;
    let client =
        ProviderClient::with_chat_base(&format!("{base}/gateway/v4/"), "fake-private").unwrap();
    let list = client
        .discover_chat_models(CatalogSource::Standard, &[])
        .await
        .unwrap();
    assert_eq!(
        client.chat_endpoint("chat/completions"),
        format!("{base}/gateway/v4/chat/completions")
    );
    assert!(!list.partial);
    assert_eq!(
        list.models,
        vec![
            json!({"id":"a"}),
            json!({"id":"b"}),
            json!({"id":"c"}),
            json!({"id":"d"})
        ]
    );
    let requests = server.await.unwrap();
    for r in &requests {
        assert!(r.starts_with("GET /gateway/v4/models"));
        assert!(r
            .to_ascii_lowercase()
            .contains("authorization: bearer fake-private"));
    }
    assert!(requests[1].contains("?cursor=x%26y "));
    assert!(requests[2].contains("?after=c "));
}

#[tokio::test]
async fn discovery_never_follows_upstream_links_or_echoes_keys_and_reports_partial_lists() {
    let (base, server) = server(vec![ok(json!({
        "data":[{"id":"ok","label":"fake-private label"},{"id":"fake-private"},{"id":"\u{202e}unsafe"},{"id":"\n"}],
        "links":{"next":"http://127.0.0.1:1/leak"}
    }))]).await;
    let list = ProviderClient::with_chat_base(&base, "fake-private")
        .unwrap()
        .discover_chat_models(CatalogSource::Standard, &[])
        .await
        .unwrap();
    assert_eq!(list.models, vec![json!({"id":"ok"})]);
    assert!(list.partial);
    assert_eq!(server.await.unwrap().len(), 1);
    let origin = reqwest::Url::parse(&base).unwrap();
    assert!(next_page(&origin, &json!({"next":"https://unrelated.invalid"})).is_err());
    let (base, srv) = self::server(vec![
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
    ]).await;
    assert!(matches!(
        ProviderClient::with_chat_base(&base, "fixture")
            .unwrap()
            .discover_chat_models(CatalogSource::Standard, &[])
            .await,
        Err(ProviderError::Http { status: 302, .. })
    ));
    srv.await.unwrap();
}

#[tokio::test]
async fn discovery_reports_cycles_limits_and_malformed_pages_without_losing_valid_ids() {
    let rows = (0..750)
        .map(|id| json!({"id":format!("id/{id}")}))
        .collect::<Vec<_>>();
    let (base, server) = server(vec![
        ok(json!({"data":rows,"next_page_token":"dup"})),
        ok(json!({"data":[{"id":"new"}],"next_page_token":"dup"})),
    ])
    .await;
    let list = ProviderClient::with_chat_base(&base, "")
        .unwrap()
        .discover_chat_models(CatalogSource::Standard, &[])
        .await
        .unwrap();
    assert!(list.partial);
    assert_eq!(list.models.len(), 751);
    assert_eq!(server.await.unwrap().len(), 2);
    let (base, server) = self::server(vec![ok(
        json!({"models":(0..MAX_MODELS+2).map(|i|format!("item-{i}")).collect::<Vec<_>>()}),
    )])
    .await;
    let list = ProviderClient::with_chat_base(&base, "")
        .unwrap()
        .discover_chat_models(CatalogSource::Standard, &[])
        .await
        .unwrap();
    assert!(list.partial);
    assert_eq!(list.models.len(), MAX_MODELS);
    server.await.unwrap();
}

#[tokio::test]
async fn discovery_native_catalogs_enrich_without_prompts_or_reloading_unchanged_tags() {
    let tags = json!({"models":[{"name":"exact:tag","digest":"a".repeat(64)}]});
    let (base, srv) = server(vec![ok(tags.clone()),ok(json!({
        "capabilities":["vision","tools","thinking","completion"],
        "model_info":{"general.architecture":"fixture","fixture.context_length":12288,"unused":"private"}
    })),ok(tags)]).await;
    let client = ProviderClient::with_chat_base(&format!("{base}/v1"), "").unwrap();
    let list = client
        .discover_chat_models(CatalogSource::Ollama, &[])
        .await
        .unwrap();
    let cached = client
        .discover_chat_models(CatalogSource::Ollama, &list.models)
        .await
        .unwrap();
    assert_eq!(cached.models, list.models);
    assert!(!cached.partial);
    let m = &list.models[0];
    assert_eq!(m["context_length"], 12288);
    assert_eq!(m["vision"], true);
    assert_eq!(m["reasoning"], true);
    assert_eq!(m["tools"], true);
    assert!(!m.to_string().contains("private"));
    let reqs = srv.await.unwrap();
    assert!(reqs[0].starts_with("GET /api/tags "));
    assert!(reqs[1].starts_with("POST /api/show "));
    assert!(reqs[1].ends_with(r#"{"model":"exact:tag"}"#));
    assert!(reqs[2].starts_with("GET /api/tags "));
    let (base, srv) = server(vec![ok(json!({"models":[
        {"key":"local-id","max_context_length":32768,"display_name":"Local","capabilities":{"vision":false,"trained_for_tool_use":true}},
        {"key":"embed","type":"embedding"}
    ]}))]).await;
    let list = ProviderClient::with_chat_base(&format!("{base}/v1"), "")
        .unwrap()
        .discover_chat_models(CatalogSource::LmStudio, &[])
        .await
        .unwrap();
    assert_eq!(
        list.models[0],
        json!({"id":"local-id","label":"Local","context_length":32768,"vision":false,"tools":true})
    );
    assert_eq!(list.models[1]["chat"], false);
    assert!(srv.await.unwrap()[0].starts_with("GET /api/v1/models "));
}

#[tokio::test]
async fn discovery_individual_details_require_exact_ids_and_do_not_repeat_on_refresh() {
    let discovery =
        json!({"data":[{"id":"org/name?x=1","name":"Human label","supports_vision":false}]});
    let (base, srv) = server(vec![
        ok(discovery.clone()),
        ok(json!({
            "id":"org/name?x=1","context_length":54321,"supports_vision":true,"supports_video":true,
            "max_output_tokens":768,"data":"fixture-private"
        })),
        ok(discovery.clone()),
        ok(discovery),
        ok(json!({"id":"other","context_length":123})),
    ])
    .await;
    let client =
        ProviderClient::with_chat_base(&format!("{base}/gateway/v4"), "fixture-private").unwrap();
    let first = client
        .discover_chat_models(CatalogSource::Detailed, &[])
        .await
        .unwrap();
    let row = &first.models[0];
    assert!(!first.partial);
    assert_eq!(row["label"], "Human label");
    assert_eq!(row["context_length"], 54321);
    assert_eq!(row["vision"], false);
    assert_eq!(row["video"], true);
    assert!(!row.to_string().contains("fixture-private"));
    let cached = client
        .discover_chat_models(CatalogSource::Detailed, &first.models)
        .await
        .unwrap();
    assert_eq!(first.models, cached.models);
    let mismatch = client
        .discover_chat_models(CatalogSource::Detailed, &[])
        .await
        .unwrap();
    assert!(mismatch.partial);
    assert!(mismatch.models[0]["context_length"].is_null());
    let requests = srv.await.unwrap();
    assert_eq!(requests.len(), 5);
    for i in [1, 4] {
        assert!(requests[i].starts_with("GET /gateway/v4/models/org%2Fname%3Fx=1 "));
    }
}

#[test]
fn discovery_next_link_only_copies_pagination_fields_at_the_exact_catalog_path() {
    let url = reqwest::Url::parse("https://gateway.test/team/v1/models").unwrap();
    let next = |value: &str| next_page(&url, &json!({"next":value}));
    assert_eq!(
        next("?offset=50&limit=5").unwrap().unwrap().as_str(),
        "https://gateway.test/team/v1/models?offset=50&limit=5"
    );
    for link in [
        "https://other.invalid/team/v1/models?cursor=A",
        "/other-tenant/v1/models?cursor=A",
        "http://gateway.test/team/v1/models?cursor=A",
        "//user@gateway.test/team/v1/models?cursor=A",
        "?cursor=A&token=private",
        "?cursor=a&cursor=b",
        "?cursor=a#other",
        "?cursor=a%0A",
        "?cursor=",
    ] {
        assert!(next(link).is_err(), "{link}");
    }
    assert!(valid_text("example", 200, "a"));
    assert!(!valid_text("a", 200, "a"));
}

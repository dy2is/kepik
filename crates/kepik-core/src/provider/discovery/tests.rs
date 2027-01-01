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
    // These fixtures serve only list pages. Declare the detail endpoint
    // unsupported so a closed listener cannot masquerade as a partial page.
    let list = client
        .discover_chat_models_cached(CatalogSource::Standard, &[], true)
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
    assert_eq!(requests.len(), 3);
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
        .discover_chat_models_cached(CatalogSource::Standard, &[], true)
        .await
        .unwrap();
    assert_eq!(list.models, vec![json!({"id":"ok"})]);
    assert!(list.partial);
    assert_eq!(server.await.unwrap().len(), 1);
    let origin = reqwest::Url::parse(&base).unwrap();
    assert!(next_page(&origin, &json!({"next":"https://unrelated.invalid"})).is_err());
    // Same path, scheme, port and valid pagination query. Only the host differs.
    let mut other = origin.clone();
    other.set_host(Some("unrelated.invalid")).unwrap();
    other.set_query(Some("cursor=x"));
    assert!(next_page(&origin, &json!({"links":{"next":other.as_str()}})).is_err());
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
        .discover_chat_models_cached(CatalogSource::Standard, &[], true)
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
        .discover_chat_models_cached(CatalogSource::Standard, &[], true)
        .await
        .unwrap();
    assert!(list.partial);
    assert_eq!(list.models.len(), MAX_MODELS);
    assert_eq!(server.await.unwrap().len(), 1);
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
    assert!(!mismatch.partial);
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

#[test]
fn discovery_broadens_limits_capabilities_modalities_types_and_labels_safely() {
    let d = |v| describe("m-id", &v, "secret-key", CatalogSource::Standard);

    // plural `limits.*`, camelCase limits, root `max_tokens`, and `title`/`model_name` labels
    let m1 = d(json!({
        "title": "Title Label",
        "limits": {"context_window": 131072, "max_input_tokens": 120000, "max_completion_tokens": 8192}
    }));
    assert_eq!(m1["label"], "Title Label");
    assert_eq!(m1["context_length"], 131072);
    assert_eq!(m1["max_input_tokens"], 120000);
    assert_eq!(m1["max_output_tokens"], 8192);

    let m2 = d(json!({
        "model_name": "Alt Name",
        "contextLength": 65536,
        "maxInputTokens": 60000,
        "maxOutputTokens": 4096
    }));
    assert_eq!(m2["label"], "Alt Name");
    assert_eq!(m2["context_length"], 65536);
    assert_eq!(m2["max_input_tokens"], 60000);
    assert_eq!(m2["max_output_tokens"], 4096);

    // llama.cpp / TGI / ExLlama / DeepInfra / root `context` / `max_tokens`
    assert_eq!(
        d(json!({"meta": {"n_ctx_train": 32768}, "max_tokens": 2048}))["context_length"],
        32768
    );
    assert_eq!(
        d(json!({"meta": {"n_ctx_train": 32768}, "max_tokens": 2048}))["max_output_tokens"],
        2048
    );
    assert_eq!(d(json!({"n_ctx": 16384}))["context_length"], 16384);
    assert_eq!(d(json!({"ctx_len": 8192}))["context_length"], 8192);
    assert_eq!(d(json!({"max_seq_len": 40960}))["context_length"], 40960);
    assert_eq!(
        d(json!({"max_sequence_length": 24576}))["context_length"],
        24576
    );
    assert_eq!(
        d(json!({"max_position_embeddings": 131072}))["context_length"],
        131072
    );
    assert_eq!(
        d(json!({"max_total_tokens": 98304}))["context_length"],
        98304
    );
    assert_eq!(d(json!({"context": 50000}))["context_length"], 50000);
    assert_eq!(
        d(json!({"metadata": {"context_length": 100000, "max_output_tokens": 4096}}))
            ["context_length"],
        100000
    );
    assert_eq!(
        d(json!({"metadata": {"context_length": 100000, "max_output_tokens": 4096}}))
            ["max_output_tokens"],
        4096
    );
    assert_eq!(
        d(json!({"metadata": {"max_tokens": 131072}}))["context_length"],
        131072
    );
    assert!(d(json!({"metadata": {"max_tokens": 131072}}))["max_output_tokens"].is_null());
    assert!(d(json!({"metadata": {"max_tokens": 4096}}))["context_length"].is_null());
    assert_eq!(
        d(json!({"metadata": {"max_tokens": 4096}}))["max_output_tokens"],
        4096
    );

    // Ollama `parameters` num_ctx overrides `model_info` trained context
    let ollama = describe(
        "llama3",
        &json!({
            "model_info": {"general.architecture": "llama", "llama.context_length": 131072},
            "parameters": "temperature 0.7\nnum_ctx 16384\n"
        }),
        "",
        CatalogSource::Ollama,
    );
    assert_eq!(ollama["context_length"], 16384);

    // Explicit {"supported": bool} across ALL capability flags (fixes `reasoning: {"supported": false}` bug)
    let caps = d(json!({
        "capabilities": {
            "vision": {"supported": false},
            "video": {"supported": true},
            "audio": {"supported": false},
            "tools": {"supported": true},
            "reasoning": {"supported": false},
            "streaming": {"supported": true},
            "structured_outputs": {"supported": false},
            "pdf_input": {"supported": true}
        }
    }));
    assert_eq!(caps["vision"], false);
    assert_eq!(caps["video"], true);
    assert_eq!(caps["audio"], false);
    assert_eq!(caps["tools"], true);
    assert_eq!(caps["reasoning"], false);
    assert_eq!(caps["streaming"], true);
    assert_eq!(caps["structured_output"], false);
    assert_eq!(caps["input_modalities"], json!(["pdf"]));
    assert!(caps["chat"].is_null());

    // Capability aliases + `features` object/array + `response_format`
    let aliases = d(json!({
        "features": ["tool_use", "image_input", "audio_input", "video_input"],
        "supports_thinking": true,
        "supports_native_streaming": true,
        "supported_parameters": ["response_format"]
    }));
    for k in [
        "tools",
        "vision",
        "audio",
        "video",
        "reasoning",
        "streaming",
        "structured_output",
    ] {
        assert_eq!(aliases[k], true, "{k}");
    }
    let feat_obj = d(json!({
        "features": {"tool_call": true, "json_mode": true, "stream": true, "reasoning": {"supported": true}}
    }));
    assert_eq!(feat_obj["tools"], true);
    assert_eq!(feat_obj["structured_output"], true);
    assert_eq!(feat_obj["streaming"], true);
    assert_eq!(feat_obj["reasoning"], true);

    // String `architecture.modality` & plural modalities
    let mod_str = d(json!({"architecture": {"modality": "text+image->text"}}));
    assert_eq!(mod_str["input_modalities"], json!(["text", "image"]));
    assert_eq!(mod_str["output_modalities"], json!(["text"]));
    assert_eq!(mod_str["vision"], true);

    let plural = d(json!({
        "input_modalities": ["text", "images", "videos", "files", "documents"],
        "output_modalities": ["text"]
    }));
    assert_eq!(
        plural["input_modalities"],
        json!(["text", "image", "video", "file"])
    );

    // Non-chat types
    for ty in [
        "moderation",
        "tts",
        "audio_speech",
        "speech",
        "image",
        "video",
        "video_generation",
        "realtime",
        "transcribe",
    ] {
        assert_eq!(d(json!({"type": ty}))["chat"], false, "{ty}");
    }
}

#[tokio::test]
async fn discovery_retries_transient_details_without_poisoning_the_endpoint_cache() {
    let rows = ok(json!({"data":[{"id":"a"},{"id":"b"},{"id":"c"},{"id":"d"}]}));
    let offline = "HTTP/1.1 503 Offline\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (base, srv) = server(vec![
        rows,
        offline.into(),
        offline.into(),
        offline.into(),
        ok(json!({"data":[{"id":"a"},{"id":"b"}]})),
        ok(json!({"id":"a","context_length":4096})),
        offline.into(),
        ok(json!({"data":[{"id":"a"},{"id":"b"}]})),
        ok(json!({"id":"b","context_length":8192})),
        ok(json!({"data":[{"id":"a","detail_transient":true}]})),
        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
    ])
    .await;
    let client = ProviderClient::with_chat_base(&format!("{base}/v1"), "k").unwrap();
    let mut list = DiscoveredModels::default();
    for pass in 0..3 {
        list = client
            .discover_chat_models_cached(
                CatalogSource::Standard,
                &list.models,
                list.detail_endpoint_unsupported,
            )
            .await
            .unwrap();
        assert_eq!(list.partial, pass < 2);
        assert!(!list.detail_endpoint_unsupported);
        if pass == 0 {
            assert!(list.models[..3]
                .iter()
                .all(|m| m["detail_transient"] == true));
            assert!(list.models[3]["detail_transient"].is_null());
        } else {
            assert_eq!(list.models[0]["context_length"], 4096);
            assert_eq!(list.models[1]["detail_transient"] == true, pass == 1);
        }
    }
    assert_eq!(list.models[1]["context_length"], 8192);
    let denied = client
        .discover_chat_models(CatalogSource::Standard, &[])
        .await
        .unwrap();
    assert!(denied.models[0]["detail_transient"].is_null());
    assert_eq!(srv.await.unwrap().len(), 11);
}

#[tokio::test]
async fn discovery_standard_enrichment_short_circuits_on_404_without_partial_and_respects_cache_hint(
) {
    // 1) Server returns 404 on first GET /models/{id}: must stop after 1 detail request,
    //    leave `partial == false`, and report `detail_endpoint_unsupported == true`.
    //    Bare rows are then looked up once on each native list route.
    let (base, srv) = server(vec![
        ok(json!({"data":[{"id":"m1"},{"id":"m2"},{"id":"m3"}]})),
        NOT_FOUND.into(),
        NOT_FOUND.into(),
        NOT_FOUND.into(),
        NOT_FOUND.into(),
        ok(json!({"data":[{"id":"m1"},{"id":"m2"},{"id":"m3"}]})),
    ])
    .await;
    let client = ProviderClient::with_chat_base(&format!("{base}/v1"), "k").unwrap();
    let first = client
        .discover_chat_models(CatalogSource::Standard, &[])
        .await
        .unwrap();
    assert!(!first.partial);
    assert!(first.detail_endpoint_unsupported);
    assert_eq!(first.models.len(), 3);

    // 2) Subsequent call with `detail_endpoint_unsupported == true` issues ONLY GET /v1/models.
    let second = client
        .discover_chat_models_cached(
            CatalogSource::Standard,
            &first.models,
            first.detail_endpoint_unsupported,
        )
        .await
        .unwrap();
    assert!(!second.partial);
    assert!(second.detail_endpoint_unsupported);
    let reqs = srv.await.unwrap();
    let paths = [
        "/v1/models",
        "/v1/models/m1",
        "/model_group/info",
        "/api/v1/models",
        "/api/tags",
        "/v1/models",
    ];
    assert_eq!(reqs.len(), paths.len());
    for (request, path) in reqs.iter().zip(paths) {
        assert!(request.starts_with(&format!("GET {path} ")), "{request}");
    }

    // 3) Standard mode enriches automatically when supported, and capping at MAX_DETAILS
    //    never sets `partial = true`.
    let many: Vec<_> = (0..30)
        .map(|i| json!({"id": format!("model-{i}")}))
        .collect();
    let mut responses = vec![ok(json!({"data": many}))];
    for i in 0..MAX_DETAILS {
        responses.push(ok(
            json!({"id": format!("model-{i}"), "context_length": 65536}),
        ));
    }
    let (base, srv) = server(responses).await;
    let enriched = ProviderClient::with_chat_base(&format!("{base}/v1"), "k")
        .unwrap()
        .discover_chat_models(CatalogSource::Standard, &[])
        .await
        .unwrap();
    assert!(!enriched.partial);
    assert!(!enriched.detail_endpoint_unsupported);
    assert_eq!(enriched.models[0]["context_length"], 65536);
    assert!(enriched.models[MAX_DETAILS]["context_length"].is_null());
    assert_eq!(srv.await.unwrap().len(), 1 + MAX_DETAILS);
}

const NOT_FOUND: &str = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

#[tokio::test]
async fn bare_standard_lists_get_their_facts_from_the_servers_own_route_once() {
    let bare = |id: &str| ok(json!({"data":[{"id":id,"object":"model","owned_by":"library"}]}));
    // https://docs.litellm.ai/docs/completion/vision
    let litellm = ok(json!({"data":[{"model_group":"m","providers":["openai"],
        "max_input_tokens":922000,"max_output_tokens":128000,"mode":"chat",
        "supports_vision":true,"supports_function_calling":true}]}));
    // https://lmstudio.ai/docs/developer/rest/list
    let lmstudio = ok(
        json!({"models":[{"type":"llm","key":"m","max_context_length":262144,
        "loaded_instances":[{"id":"m","config":{"context_length":8192}},
                            {"id":"m:2","config":{"context_length":4096}}],
        "capabilities":{"vision":true,"trained_for_tool_use":true,
                        "reasoning":{"allowed_options":["low","high"],"default":"low"}}}]}),
    );
    // https://docs.ollama.com/api-reference/show-model-details
    let tags = ok(json!({"models":[{"name":"m","model":"m","digest":"a".repeat(64)}]}));
    let show = ok(json!({"capabilities":["completion","thinking","vision"],
        "thinking":{"values":["low","medium","high"],"default":"medium"},
        "model_info":{"general.architecture":"f","f.context_length":131072}}));
    let missing = || NOT_FOUND.to_owned();
    for (replies, window, levels) in [
        (vec![litellm], json!(null), json!(null)),
        (
            vec![missing(), lmstudio],
            json!(4096),
            json!(["low", "high"]),
        ),
        (
            vec![missing(), missing(), tags, show],
            json!(131072),
            json!(["low", "medium", "high"]),
        ),
    ] {
        let count = replies.len();
        let mut all = vec![bare("m"), missing()];
        all.extend(replies);
        all.push(bare("m"));
        let (base, srv) = server(all).await;
        let client = ProviderClient::with_chat_base(&format!("{base}/v1"), "k").unwrap();
        let first = client
            .discover_chat_models(CatalogSource::Standard, &[])
            .await
            .unwrap();
        assert_eq!(first.models[0]["context_length"], window);
        assert_eq!(first.models[0]["reasoning_levels"], levels);
        assert_eq!(first.models[0]["vision"], true);
        assert!(!first.partial);
        // An automatic refresh reads the list alone and keeps the facts.
        let second = client
            .discover_chat_models_cached(CatalogSource::Standard, &first.models, true)
            .await
            .unwrap();
        assert_eq!(second.models[0]["reasoning_levels"], levels);
        assert_eq!(second.models[0]["vision"], true);
        assert_eq!(srv.await.unwrap().len(), 3 + count);
    }
}

#[tokio::test]
async fn native_routes_are_asked_only_at_the_root_of_an_address_with_a_bare_list() {
    for (prefix, row) in [
        ("/gateway/v1", json!({"id":"m"})),
        ("/v1", json!({"id":"m","max_model_len":4096})),
    ] {
        let facts = ok(json!({"data":[{"model_group":"m","supports_vision":true}]}));
        let list = ok(json!({"data":[row]}));
        let (base, srv) = server(vec![list, NOT_FOUND.into(), facts]).await;
        let list = ProviderClient::with_chat_base(&format!("{base}{prefix}"), "k")
            .unwrap()
            .discover_chat_models(CatalogSource::Standard, &[])
            .await
            .unwrap();
        assert!(list.models[0]["vision"].is_null());
        srv.abort();
    }
}

#[test]
fn the_window_a_server_was_started_with_beats_the_trained_one() {
    let d = |raw| describe("m", &raw, "", CatalogSource::Standard);
    // https://github.com/ggml-org/llama.cpp/blob/master/tools/server/server-context.cpp
    let llama = json!({"id":"m","meta":{"n_ctx":8192,"n_ctx_train":131072}});
    assert_eq!(d(llama)["context_length"], 8192);
    assert_eq!(
        d(json!({"capabilities":["Vision","Tools"]}))["vision"],
        true
    );
}

#[test]
fn discovery_reports_levels_files_and_newer_names() {
    let row = |v| describe("m", &v, "", CatalogSource::Standard);
    // The shape Experiential Labs returned on 2026-12-30.
    let m = row(json!({"id":"m","supports_reasoning":true,
        "supported_reasoning_efforts":["none","low","high","max"],
        "supports_image_input":false,"supports_pdf_input":false,
        "context_window_tokens":1000,"maximum_output_tokens":100}));
    assert_eq!(m["reasoning_levels"], json!(["none", "low", "high", "max"]));
    assert_eq!(m["reasoning_origin"], "reported");
    assert_eq!(m["file"], false);
    assert_eq!(m["context_length"], 1000);
    assert_eq!(m["max_output_tokens"], 100);
    let m =
        row(json!({"supports_image_in":true,"supports_video_in":true,"supports_reasoning":true}));
    assert_eq!((&m["vision"], &m["video"]), (&json!(true), &json!(true)));
    assert_eq!(m["reasoning_origin"], "standard");
    assert_eq!(
        row(json!({"input_modalities":["text","pdf"]}))["file"],
        true
    );
    assert_eq!(row(json!({"input_modalities":["text"]}))["file"], false);
    assert!(row(json!({"id":"m"})).get("file").is_none());
    assert_eq!(
        row(json!({"supported_features":["reasoning"]}))["reasoning"],
        true
    );
}

#[test]
fn listed_levels_replace_assumed_ones_as_a_whole() {
    let row = |v| describe("m", &v, "", CatalogSource::Standard);
    let assumed = row(json!({"supports_reasoning":true}));
    let listed = row(json!({"reasoning":{"supported_efforts":["high"],"default_effort":"high"}}));
    let mut merged = assumed.clone();
    merge_missing(&mut merged, &listed);
    assert_eq!(merged["reasoning_levels"], json!(["high"]));
    assert_eq!(merged["reasoning_origin"], "reported");
    let mut kept = listed.clone();
    merge_missing(&mut kept, &assumed);
    assert_eq!(kept, listed);
}

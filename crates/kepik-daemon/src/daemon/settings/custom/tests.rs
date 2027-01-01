use super::super::tests::paired;
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn custom_provider_requires_a_clean_explicit_destination() {
    for base in [
        "file:///tmp/x",
        "http://example.test",
        "http://127.0.0.1.evil.invalid",
        "https://alice:pass@example.org",
        "https://user@example.org",
        "https://example.org/v1?key=x",
        "https://example.org#key",
        "https://example.org/v1/models",
        "https://example.org/chat/completions",
        "https://example.org\\@other.example",
        "https://exa\nmple.org",
    ] {
        assert!(canonical_base(base).is_err(), "{base}");
    }
    assert_eq!(
        canonical_base("http://[::1]:8000").unwrap(),
        "http://[::1]:8000/v1"
    );
    assert_eq!(
        canonical_base("https://Gateway.EXAMPLE:443/org/v4/").unwrap(),
        "https://gateway.example/org/v4"
    );
    assert_eq!(
        template("https://gateway.example/org", "hidden").unwrap(),
        "https://gateway.example/org/v1"
    );
    assert!(template("https://example.org/hidden", "hidden").is_err());
}

use crate::daemon::native_route_fixture_tests::{read_request, write_response};
use tokio::net::TcpListener;

async fn rpc(d: &Daemon, mut p: Value) -> io::Result<Value> {
    p["control"] = json!("test-ui");
    d.settings_request(&p).await
}

fn custom_row<'a>(info: &'a Value, id: &str) -> &'a Value {
    info["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap()
}

async fn fixture() -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    (
        format!("http://{}/gateway/v4", listener.local_addr().unwrap()),
        listener,
    )
}

async fn list(listener: &TcpListener, key: &str, items: Value) {
    let (mut socket, _) = read_request(listener, "GET /gateway/v4/models", key).await;
    write_response(
        &mut socket,
        "application/json",
        &json!({"data":items}).to_string(),
    )
    .await;
}

async fn not_found(listener: &TcpListener, path: &str, key: &str) {
    let (mut socket, _) =
        read_request(listener, &format!("GET /gateway/v4/models/{path}"), key).await;
    socket
        .get_mut()
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
}

async fn preview(d: &Daemon, url: &str, key: &str, label: &str) -> Value {
    rpc(
        d,
        json!({"op":"preview_provider","base_url":url,"key":key,"label":label}),
    )
    .await
    .unwrap()
}

async fn save(d: &Daemon, preview: &Value, key: &str) -> Value {
    rpc(
        d,
        json!({"op":"save_provider","preview_id":preview["preview_id"],"key":key}),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn custom_provider_preview_is_paired_single_use_and_bound_to_the_exact_key() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (url, listener) = fixture().await;
    let key = "synthetic-key-one";
    let p = json!({"op":"preview_provider","base_url":url,"key":key,"label":"Studio"});
    assert!(d.settings_request(&p).await.is_err());
    assert!(rpc(&d, json!({"op":"save_provider","key":key}))
        .await
        .is_err());
    assert!(rpc(
        &d,
        json!({"op":"preview_provider","label":"Invalid","base_url":url,"provider":"openai"})
    )
    .await
    .is_err());
    assert!(
        rpc(&d, json!({"op":"save_key","provider":fresh(),"key":key}))
            .await
            .is_err()
    );
    let service = tokio::spawn(async move {
        list(&listener,key,json!([{"id":"chat","context_length":128000,"supports_vision":true},{"id":"embeddings","type":"embedding"}])).await;
        list(&listener,key,json!([{"id":"chat","context_length":128000},{"id":"embeddings","type":"embedding"},{"id":"new-model"}])).await;
        not_found(&listener, "chat", key).await;
        list(&listener, key, json!([{"id":"new-model"}])).await;
    });
    let pre = rpc(&d, p).await.unwrap();
    assert_eq!(pre["preview_models"][0]["vision"], true);
    assert_eq!(pre["preview_models"][0]["context_length"], 128000);
    assert_eq!(pre["preview_models"][1]["chat"], false);
    assert!(d.settings.account_info()["profiles"]
        .as_object()
        .unwrap()
        .is_empty());
    assert!(!vault::exists(root.path(), "custom"));
    assert!(rpc(
        &d,
        json!({"op":"save_provider","preview_id":pre["preview_id"],"key":"substitute"})
    )
    .await
    .is_err());
    let saved = save(&d, &pre, key).await;
    assert!(d.settings.preview.lock().unwrap().is_none());
    let id = saved["saved_provider"].as_str().unwrap();
    assert!(is_id(id));
    let def = custom_row(&saved, id);
    assert_eq!(def["origin"], url);
    assert_eq!(def["label"], "Studio");
    assert_eq!(
        saved["profiles"][id]["accounts"].as_array().unwrap().len(),
        1
    );
    assert!(rpc(
        &d,
        json!({"op":"save_provider","preview_id":pre["preview_id"],"key":key})
    )
    .await
    .is_err());
    let connect = json!({"op":"connect","provider":id});
    let models = rpc(&d, connect.clone()).await.unwrap();
    assert_eq!(models["models"][2]["id"], "new-model");
    for status in [&pre, &saved, &models] {
        assert!(!status.to_string().contains(key));
    }
    let workspace = tempfile::tempdir().unwrap();
    let mut start = json!({"op":"start","provider":id,"model":"embeddings","cwd":workspace.path()});
    assert!(rpc(&d, start.clone()).await.is_err());
    start["model"] = json!("chat");
    let started = rpc(&d, start.clone()).await.unwrap();
    let sid = started["session_id"].as_str().unwrap();
    let meta = d.open_client_journal(sid).unwrap().meta();
    assert_eq!(meta["connection"], id);
    assert!(!format!("{meta:?}").contains(&url));
    assert!(!format!("{meta:?}").contains(key));
    assert_eq!(d.settings.label(&meta), "Custom · Studio");
    let fresh = rpc(&d, connect).await.unwrap();
    assert_eq!(fresh["models"], json!([{"id":"new-model"}]));
    assert!(rpc(&d, start).await.is_err());
    service.await.unwrap();
}

#[tokio::test]
async fn custom_provider_edits_preserve_same_address_and_never_forward_old_keys_to_a_replacement() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (base, old) = fixture().await;
    let (target, new) = fixture().await;
    let key = "synthetic-old-key";
    let service = tokio::spawn(async move {
        for _ in 0..2 {
            list(&old, key, json!([{"id":"chat"}])).await;
            not_found(&old, "chat", key).await;
        }
        let (mut socket, _) = new.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let n = socket.read(&mut bytes).await.unwrap();
        let request = String::from_utf8_lossy(&bytes[..n]);
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
        assert!(!request.contains(key));
        let body = r#"{"data":[{"id":"other"}]}"#;
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });
    let saved = save(&d, &preview(&d, &base, key, "First").await, key).await;
    let id = saved["saved_provider"].as_str().unwrap();
    rpc(
        &d,
        json!({"op":"set_model_override","provider":id,"model":"chat","override":{"vision":true}}),
    )
    .await
    .unwrap();
    let old_rev = &custom_row(&saved, id)["revision"];
    let mut edit = json!({"op":"preview_provider","provider":id,"base_url":base,"label":"Renamed","revision":old_rev,"manual":["manual-id"]});
    let pre = rpc(&d, edit.clone()).await.unwrap();
    assert_eq!(
        pre["preview_models"][1],
        json!({"id":"manual-id","manual":true})
    );
    assert_eq!(pre["replace"], false);
    let renamed = save(&d, &pre, "").await;
    assert_eq!(renamed["saved_provider"], id);
    assert_eq!(renamed["overrides"][id]["chat"]["vision"], true);
    assert_eq!(renamed["profiles"][id], saved["profiles"][id]);
    assert!(rpc(
        &d,
        json!({"op":"remove_provider","provider":id,"revision":old_rev})
    )
    .await
    .is_err());
    edit["revision"] = custom_row(&renamed, id)["revision"].clone();
    edit["base_url"] = json!(target);
    let other = rpc(&d, edit).await.unwrap();
    assert_eq!(other["replace"], true);
    let mut confirm = json!({"op":"save_provider","preview_id":other["preview_id"]});
    assert!(rpc(&d, confirm.clone()).await.is_err());
    assert_eq!(d.settings.saved(id).as_deref(), Some(key));
    confirm["replace"] = json!(true);
    let changed = rpc(&d, confirm).await.unwrap();
    let replacement = changed["saved_provider"].as_str().unwrap();
    assert_ne!(id, replacement);
    assert_eq!(changed["overrides"], json!({}));
    assert_eq!(
        changed["notice"],
        "Provider saved. The old model settings were removed."
    );
    assert!(changed["profiles"][id].is_null());
    assert_eq!(custom_row(&changed, replacement)["anonymous"], true);
    let meta = json!({"connection":id});
    assert!(d
        .selected_client("old", meta.as_object().unwrap(), "chat")
        .is_err());
    let meta = json!({"connection":replacement});
    assert!(d
        .selected_client("new", meta.as_object().unwrap(), "chat")
        .unwrap()
        .is_some());
    let deleted=rpc(&d,json!({"op":"remove_provider","provider":replacement,"revision":custom_row(&changed,replacement)["revision"]})).await.unwrap();
    assert!(deleted["profiles"][replacement].is_null());
    assert!(d
        .selected_client("new", meta.as_object().unwrap(), "chat")
        .is_err());
    service.await.unwrap();
}

#[tokio::test]
async fn a_replacement_that_brings_its_own_model_settings_does_not_say_they_were_removed() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (base, old) = fixture().await;
    let (target, new) = fixture().await;
    let (key, new_key) = ("synthetic-old-key", "synthetic-new-key");
    let service = tokio::spawn(async move {
        for (listener, key) in [(&old, key), (&new, new_key)] {
            list(listener, key, json!([{"id":"chat"}])).await;
            not_found(listener, "chat", key).await;
        }
    });
    let own = json!({"chat":{"vision":true}});
    let first = preview(&d, &base, key, "First").await;
    let mut request = json!({"op":"save_provider","preview_id":first["preview_id"],
        "key":key,"overrides":own});
    let saved = rpc(&d, request.clone()).await.unwrap();
    let id = saved["saved_provider"].as_str().unwrap();
    let next = rpc(
        &d,
        json!({"op":"preview_provider","provider":id,"base_url":target,"label":"Second",
            "key":new_key,"revision":custom_row(&saved, id)["revision"]}),
    )
    .await
    .unwrap();
    request["preview_id"] = next["preview_id"].clone();
    request["key"] = json!(new_key);
    request["replace"] = json!(true);
    let changed = rpc(&d, request).await.unwrap();
    let replacement = changed["saved_provider"].as_str().unwrap();
    assert_ne!(id, replacement);
    assert_eq!(changed["overrides"], json!({replacement: own}));
    assert_eq!(
        changed["notice"],
        "Provider saved. Choose a model or add another key."
    );
    service.await.unwrap();
}

#[tokio::test]
async fn custom_provider_manual_only_requires_explicit_ids_and_never_overrides_access_denial() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (url, listener) = fixture().await;
    let key = "synthetic-key";
    let server = tokio::spawn(async move {
        for status in [404, 401, 404] {
            let (mut socket, _) = read_request(&listener, "GET /gateway/v4/models", key).await;
            socket
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let mut request = json!({"op":"preview_provider","base_url":url,"label":"Manual","key":key});
    assert!(rpc(&d, request.clone()).await.is_err());
    request["manual"] = json!(["exact-id", "exact-id"]);
    assert!(rpc(&d, request.clone()).await.is_err());
    let out = rpc(&d, request).await.unwrap();
    assert_eq!(out["partial"], true);
    assert_eq!(
        out["preview_models"],
        json!([{"id":"exact-id","manual":true}])
    );
    server.await.unwrap();
}

#[tokio::test]
async fn custom_provider_refresh_retains_remote_models_during_a_manual_fallback_outage() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (url, listener) = fixture().await;
    let key = "test-manual-fallback";
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            list(
                &listener,
                key,
                json!([{"id":"listed","context_length":4096}]),
            )
            .await;
            not_found(&listener, "listed", key).await;
        }
        for status in [403, 401, 403].into_iter().chain([503; 8]) {
            let (mut socket, _) = read_request(&listener, "GET /gateway/v4/models", key).await;
            socket
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        list(&listener, key, json!([{"id":"new-model"}])).await;
        not_found(&listener, "new-model", key).await;
    });
    let draft = rpc(
        &d,
        json!({"op":"preview_provider","base_url":url,"key":key,
        "label":"Mixed catalog","manual":["manual"]}),
    )
    .await
    .unwrap();
    let saved = save(&d, &draft, key).await;
    let provider = &saved["saved_provider"];
    let mut request = json!({"op":"connect","provider":provider});
    let open = rpc(&d, request.clone()).await.unwrap();
    assert_eq!(open["models"][0]["context_length"], 4096);
    assert_eq!(open["models"][1]["id"], "manual");
    let id = provider.as_str().unwrap();
    let original = Instant::now() - MODEL_SELECTION_TTL / 2;
    d.settings
        .catalog
        .lock()
        .unwrap()
        .values_mut()
        .find(|c| c.provider == id)
        .unwrap()
        .created = original;
    for denied_request in [
        request.clone(),
        json!({"op":"connect","provider":provider,"refresh":true,"prefer_provider":true}),
        json!({"op":"connect","provider":provider,"refresh":true,
               "manual_reload":true,"prefer_provider":true}),
    ] {
        let denied = rpc(&d, denied_request).await.unwrap_err();
        assert_eq!(
            denied.to_string(),
            "Access denied. Check the key and server."
        );
    }
    let reopened = rpc(&d, request.clone()).await.unwrap();
    assert_eq!(reopened["models"], open["models"]);
    assert_eq!(reopened["stale"], true);
    assert_eq!(reopened["partial"], true);
    // The terminal replaces its account state with the whole reply.
    assert_eq!(custom_row(&reopened, id), custom_row(&open, id));
    assert_eq!(reopened["profiles"], open["profiles"]);
    assert_eq!(d.settings.cached_context_window(id, "listed"), Some(4096));
    assert!(d.has_cached_catalog_model(id, "listed").unwrap());
    // Typing an ID before the outage cannot erase the remote list.
    let mut typed = request.clone();
    typed["model"] = json!("typed-id");
    rpc(&d, typed).await.unwrap();
    assert!(!d.has_cached_catalog_model(id, "listed").unwrap());
    let reopened = rpc(&d, request.clone()).await.unwrap();
    assert_eq!(reopened["models"], open["models"]);
    assert_eq!(d.settings.cached_context_window(id, "listed"), Some(4096));
    assert!(d.has_cached_catalog_model(id, "listed").unwrap());
    request["refresh"] = json!(true);
    for reload in [false, true] {
        request["manual_reload"] = json!(reload);
        let err = rpc(&d, request.clone()).await.unwrap_err();
        assert!(err.to_string().contains("Refresh failed"));
        let current = d.settings.catalog.lock().unwrap();
        assert_eq!(
            current
                .values()
                .find(|c| c.provider == provider.as_str().unwrap())
                .unwrap()
                .models[0]["id"],
            "listed"
        );
    }
    request["prefer_provider"] = json!(true);
    for reload in [false, true] {
        request["manual_reload"] = json!(reload);
        let stale = rpc(&d, request.clone()).await.unwrap();
        assert_eq!(stale["stale"], true);
        assert_eq!(stale["models"], open["models"]);
    }
    {
        let mut catalog = d.settings.catalog.lock().unwrap();
        let previous = catalog
            .values_mut()
            .find(|c| c.provider == provider.as_str().unwrap())
            .unwrap();
        assert_eq!(previous.created, original);
        previous.created = Instant::now() - MODEL_SELECTION_TTL;
    }
    let expired = rpc(&d, request.clone()).await.unwrap_err();
    assert_eq!(expired.to_string(), "Refresh failed. Try again.");
    assert!(!d
        .has_cached_catalog_model(provider.as_str().unwrap(), "listed")
        .unwrap());
    let fallback = rpc(&d, json!({"op":"connect","provider":provider}))
        .await
        .unwrap();
    assert_ne!(fallback["stale"], true);
    assert_eq!(fallback["models"], json!([{"id":"manual","manual":true}]));
    assert!(!d.has_cached_catalog_model(id, "listed").unwrap());
    let after = rpc(&d, request).await.unwrap();
    assert_ne!(after["stale"], true);
    assert_eq!(
        after["models"],
        json!([{"id":"new-model"},{"id":"manual","manual":true}])
    );
    server.await.unwrap();
}

#[tokio::test]
async fn custom_provider_reload_preserves_only_an_exact_window_during_a_detail_outage() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (url, listener) = fixture().await;
    let key = "synthetic-detail-outage";
    let server = tokio::spawn(async move {
        list(
            &listener,
            key,
            json!([{"id":"gpt-4o","context_length":8192,"supports_vision":true}]),
        )
        .await;
        for (rows, window) in [
            (
                json!([{"id":"gpt-4o"},{"id":"removed","context_length":2048,"supports_vision":true}]),
                Some(8192),
            ),
            (json!([{"id":"gpt-4o"}]), None),
            (json!([{"id":"gpt-4o","max_input_tokens":4096}]), None),
            (json!([{"id":"gpt-4o"}]), Some(3072)),
        ] {
            list(&listener, key, rows).await;
            let (mut socket, _) =
                read_request(&listener, "GET /gateway/v4/models/gpt-4o", key).await;
            if let Some(window) = window {
                write_response(
                    &mut socket,
                    "application/json",
                    &json!({"id":"gpt-4o","context_length":window}).to_string(),
                )
                .await;
            } else {
                socket
                    .get_mut()
                    .write_all(
                        b"HTTP/1.1 503 Offline\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
            }
        }
    });
    let saved = save(&d, &preview(&d, &url, key, "Limits").await, key).await;
    let id = saved["saved_provider"].as_str().unwrap();
    let meta = json!({"connection":id});
    let current_window = || {
        d.turn_route("s_test", meta.as_object().unwrap(), "gpt-4o")
            .unwrap()
            .limits
            .window()
    };
    rpc(&d, json!({"op":"connect","provider":id}))
        .await
        .unwrap();
    assert_eq!(current_window(), Some(8192));
    assert!(d.has_cached_catalog_model(id, "removed").unwrap());
    // Typing another ID in the picker does not replace the known limit
    // used by the existing conversation when the next detail request fails.
    rpc(
        &d,
        json!({"op":"connect","provider":id,"model":"other-manual"}),
    )
    .await
    .unwrap();
    assert!(d.has_cached_catalog_model(id, "other-manual").unwrap());
    assert_eq!(current_window(), Some(8192));
    for (partial, expected) in [(true, 8192), (true, 4096), (false, 3072)] {
        let out = rpc(
            &d,
            json!({"op":"connect","provider":id,"refresh":true,
            "manual_reload":true,"prefer_provider":true}),
        )
        .await
        .unwrap();
        assert_eq!(out["partial"], partial);
        assert_ne!(out["stale"], true);
        assert_eq!(out["models"].as_array().unwrap().len(), 1);
        assert!(out["models"][0].get("detail_transient").is_none());
        assert_eq!(current_window(), Some(expected));
        assert!(!d.has_cached_catalog_model(id, "other-manual").unwrap());
        assert_eq!(d.settings.cached_context_window(id, "removed"), None);
        assert!(!d.has_cached_catalog_model(id, "removed").unwrap());
        if expected == 8192 {
            assert_eq!(out["models"][0], json!({"id":"gpt-4o"}));
            assert_eq!(d.settings.cached_context_window(id, "other/gpt-4o"), None);
        }
    }
    server.await.unwrap();
}

#[tokio::test]
async fn custom_provider_auto_switch_retries_only_the_refusal_on_the_same_model_and_path() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (base, listener) = fixture().await;
    let (first, next) = ("synthetic-exhausted", "synthetic-backup");
    let server = tokio::spawn(async move {
        list(&listener, next, json!([{"id":"exact-model"}])).await;
        not_found(&listener, "exact-model", next).await;
        list(&listener, first, json!([{"id":"exact-model"}])).await;
        not_found(&listener, "exact-model", first).await;
        let mut bodies = vec![];
        for (i, key) in [first, next, next].into_iter().enumerate() {
            let (mut socket, len) =
                read_request(&listener, "POST /gateway/v4/chat/completions", key).await;
            let mut payload = vec![0; len.unwrap()];
            socket.read_exact(&mut payload).await.unwrap();
            let body: Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(body["model"], "exact-model");
            bodies.push(body);
            if i == 0 {
                let err = r#"{"error":{"code":"credit_balance_exhausted"}}"#;
                socket.get_mut().write_all(format!("HTTP/1.1 402 Payment Required\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",err.len()).as_bytes()).await.unwrap();
            } else {
                write_response(&mut socket,"text/event-stream","data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await;
            }
        }
        bodies
    });
    let pre = preview(&d, &base, next, "Lab").await;
    let saved = save(&d, &pre, next).await;
    let id = saved["saved_provider"].as_str().unwrap();
    let add = json!({"op":"save_key","provider":id,"key":first});
    let status = rpc(&d, add.clone()).await.unwrap();
    assert!(rpc(&d, add).await.is_err());
    assert_eq!(status["profiles"][id]["auto_switch"], false);
    assert_eq!(status["profiles"][id]["accounts"][1]["active"], true);
    rpc(&d, json!({"op":"auto_switch","provider":id,"enabled":true}))
        .await
        .unwrap();
    rpc(&d, json!({"op":"connect","provider":id}))
        .await
        .unwrap();
    let start = rpc(
        &d,
        json!({"op":"start","provider":id,"model":"exact-model","cwd":workspace.path()}),
    )
    .await
    .unwrap();
    let sid = start["session_id"].as_str().unwrap();
    let meta = d.open_client_journal(sid).unwrap().meta();
    for prompt in ["First request", "Next turn"] {
        let client = d
            .selected_client(sid, &meta, "exact-model")
            .unwrap()
            .unwrap();
        let mut engine = kepik_core::engine::Engine::new_with_workspace_and_provider(
            root.path(),
            sid,
            workspace.path(),
            client,
            "exact-model",
        )
        .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            engine.chat_events(prompt, |_| {}),
        )
        .await
        .unwrap()
        .unwrap();
    }
    let bodies = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bodies[0]["messages"], bodies[1]["messages"]);
    assert!(bodies[2]["messages"].to_string().contains("Next turn"));
    let status = d.settings.account_info();
    let accounts = &status["profiles"][id]["accounts"];
    assert_eq!(accounts[1]["exhausted"], true);
    assert_eq!(accounts[0]["active"], true);
    let journal = d.open_client_journal(sid).unwrap().read_all().unwrap();
    assert_eq!(
        journal.iter().filter(|e| e.kind() == Some("user")).count(),
        2
    );
    for marker in [first, next, base.as_str()] {
        assert!(!format!("{journal:?}").contains(marker));
    }
}

#[tokio::test]
#[ignore = "requires Windows DPAPI or WSL interop"]
async fn custom_provider_vault_survives_restart_and_serializes_stale_edits() {
    let home = tempfile::tempdir().unwrap();
    let d = paired(home.path());
    let (base, listener) = fixture().await;
    let key = "synthetic-key-one";
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            list(&listener, key, json!([{"id":"model"}])).await;
            not_found(&listener, "model", key).await;
        }
    });
    let saved = save(&d, &preview(&d, &base, key, "Studio").await, key).await;
    let id = saved["saved_provider"].as_str().unwrap();
    let contents = std::fs::read(home.path().join("account-custom.dpapi")).unwrap();
    for marker in [key, base.as_str(), "Studio"] {
        assert!(!String::from_utf8_lossy(&contents).contains(marker));
    }
    let other = paired(home.path());
    let info = other.settings.account_info();
    assert_eq!(custom_row(&info, id), custom_row(&saved, id));
    assert_eq!(other.settings.saved(id).as_deref(), Some(key));
    let pre = rpc(
        &d,
        json!({"op":"preview_provider","provider":id,"label":"New name",
        "base_url":base,"revision":custom_row(&saved,id)["revision"]}),
    )
    .await
    .unwrap();
    rpc(
        &other,
        json!({"op":"save_key","provider":id,"key":"synthetic-key-two"}),
    )
    .await
    .unwrap();
    assert!(rpc(
        &d,
        json!({"op":"save_provider","preview_id":pre["preview_id"]})
    )
    .await
    .is_err());
    assert_eq!(d.settings.saved(id).as_deref(), Some("synthetic-key-two"));
    assert_eq!(
        custom_row(&d.settings.account_info(), id)["label"],
        "Studio"
    );
    let accounts = other.settings.account_info()["profiles"][id]["accounts"].clone();
    for account in accounts.as_array().unwrap() {
        rpc(
            &other,
            json!({"op":"remove_account","provider":id,"account_id":account["id"]}),
        )
        .await
        .unwrap();
    }
    let empty = d.settings.account_info();
    assert_eq!(custom_row(&empty, id)["anonymous"], false);
    assert!(d.compatible_client(id).is_err());
    assert!(Settings::new(home.path(), None).account_info()["profiles"][id].is_null());
    server.await.unwrap();
}

#[tokio::test]
async fn custom_provider_visibility_is_bound_to_review_and_new_models_default_to_visible() {
    let home = tempfile::tempdir().unwrap();
    let d = paired(home.path());
    let (base, listener) = fixture().await;
    let key = "fixture-secret";
    let server = tokio::spawn(async move {
        list(&listener, key, json!([{"id":"a"},{"id":"b"}])).await;
        not_found(&listener, "a", key).await;
        for _ in 0..3 {
            list(&listener, key, json!([{"id":"new"},{"id":"a"},{"id":"b"}])).await;
            not_found(&listener, "new", key).await;
        }
    });
    let pre = preview(&d, &base, key, "Show").await;
    let mut req = json!({"op":"save_provider","preview_id":pre["preview_id"],"key":key,"hidden":["not-on-list"]});
    assert!(rpc(&d, req.clone()).await.is_err());
    req["hidden"] = json!(["a", "b"]);
    assert!(rpc(&d, req.clone()).await.is_err());
    req["hidden"] = json!(["b"]);
    let info = rpc(&d, req).await.unwrap();
    let id = info["saved_provider"].as_str().unwrap();
    let connect = json!({"op":"connect","provider":id});
    let catalog = rpc(&d, connect.clone()).await.unwrap();
    assert_eq!(catalog["models"], json!([{"id":"new"},{"id":"a"}]));
    let pre=rpc(&d,json!({"op":"preview_provider","provider":id,"revision":custom_row(&info,id)["revision"],"label":"Show","base_url":base})).await.unwrap();
    assert_eq!(pre["preview_models"].as_array().unwrap().len(), 3);
    assert_eq!(pre["hidden"], json!(["b"]));
    rpc(
        &d,
        json!({"op":"save_provider","preview_id":pre["preview_id"],"hidden":[]}),
    )
    .await
    .unwrap();
    assert_eq!(
        rpc(&d, connect).await.unwrap()["models"],
        pre["preview_models"]
    );
    server.await.unwrap();
}

#[test]
fn custom_provider_native_metadata_reaches_the_picker_without_inventing_limits() {
    use kepik_core::model_catalog::parse_page;
    let anthropic=parse_page(ProviderProtocol::Anthropic,&json!({
        "data":[{"id":"opaque","display_name":"Example","max_input_tokens":10000,"max_tokens":900,
            "capabilities":{"image_input":{"supported":true},"thinking":{"supported":false},"unsupported_custom_field":{"supported":true}}}],
        "has_more":false,
    })).unwrap();
    let row = native_model(anthropic.entries[0].clone());
    assert_eq!(
        super::super::model_limits(&row),
        kepik_core::provider::ModelLimits {
            context_length: None,
            max_input_tokens: Some(10_000),
            max_output_tokens: Some(900),
            ..Default::default()
        }
    );
    assert_eq!(
        public_models(&[row])[0],
        json!({"id":"opaque","label":"Example","context_length":10000,"max_input_tokens":10000,
        "max_output_tokens":900,"vision":true,"reasoning":false})
    );
    let google = parse_page(
        ProviderProtocol::Gemini,
        &json!({"models":[{"name":"models/embed","supportedGenerationMethods":["embedContent"]}]}),
    )
    .unwrap();
    let model = native_model(google.entries[0].clone());
    assert_eq!(model["chat"], false);
    assert!(model["vision"].is_null());
}

#[tokio::test]
async fn custom_provider_cache_retains_multiple_providers_and_reuses_unsupported_flag() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    let (base_a, listener_a) = fixture().await;
    let (base_b, listener_b) = fixture().await;
    let key_a = "key-provider-a";
    let key_b = "key-provider-b";

    let server_a = tokio::spawn(async move {
        list(
            &listener_a,
            key_a,
            json!([{"id":"alpha","context_length":262144}]),
        )
        .await;
        not_found(&listener_a, "alpha", key_a).await;
        list(
            &listener_a,
            key_a,
            json!([{"id":"alpha","context_length":262144}]),
        )
        .await;
        not_found(&listener_a, "alpha", key_a).await;
        // Second open reuses `detail_endpoint_unsupported` from cache -> no 404 probe!
        list(
            &listener_a,
            key_a,
            json!([{"id":"alpha","context_length":262144}]),
        )
        .await;
        // Explicit manual reload bypasses cache -> probes `/models/alpha` again.
        list(
            &listener_a,
            key_a,
            json!([{"id":"alpha","context_length":262144}]),
        )
        .await;
        not_found(&listener_a, "alpha", key_a).await;
    });
    let server_b = tokio::spawn(async move {
        list(
            &listener_b,
            key_b,
            json!([{"id":"beta","context_length":131072,"supports_vision":true}]),
        )
        .await;
        list(
            &listener_b,
            key_b,
            json!([{"id":"beta","context_length":131072,"supports_vision":true}]),
        )
        .await;
    });

    let saved_a = save(&d, &preview(&d, &base_a, key_a, "Provider A").await, key_a).await;
    let id_a = saved_a["saved_provider"].as_str().unwrap().to_owned();
    let saved_b = save(&d, &preview(&d, &base_b, key_b, "Provider B").await, key_b).await;
    let id_b = saved_b["saved_provider"].as_str().unwrap().to_owned();

    // Connect A (probes 404 once), then connect B (does not wipe A!).
    let res_a1 = rpc(&d, json!({"op":"connect","provider":id_a}))
        .await
        .unwrap();
    assert_eq!(res_a1["partial"], false);
    let res_b = rpc(&d, json!({"op":"connect","provider":id_b}))
        .await
        .unwrap();
    assert_eq!(res_b["partial"], false);

    // Both A and B remain cached simultaneously.
    assert_eq!(
        d.settings.cached_context_window(&id_a, "alpha"),
        Some(262_144)
    );
    assert_eq!(
        d.settings.cached_context_window(&id_b, "beta"),
        Some(131_072)
    );
    assert_eq!(
        d.settings
            .cached_context_window(&id_a, &format!("{id_a}/alpha")),
        Some(262_144)
    );
    assert_eq!(
        d.settings.cached_context_window(&id_a, "lyber/alpha"),
        Some(262_144)
    );

    // Re-opening A skips the 404 probe via cached `detail_endpoint_unsupported`.
    let res_a2 = rpc(&d, json!({"op":"connect","provider":id_a}))
        .await
        .unwrap();
    assert_eq!(res_a2["partial"], false);
    // Explicit manual reload bypasses cache and probes again.
    let res_a3 = rpc(
        &d,
        json!({"op":"connect","provider":id_a,"refresh":true,"manual_reload":true}),
    )
    .await
    .unwrap();
    assert_eq!(res_a3["partial"], false);

    server_a.await.unwrap();
    server_b.await.unwrap();
}

#[tokio::test]
async fn model_settings_round_trip_from_preview_to_wire_and_restart() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let d = paired(home.path());
    let (base, listener) = fixture().await;
    let key = "fixture-model-facts";
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            list(
                &listener,
                key,
                json!([{
                "id":"brief","vision":false,"tools":true,"reasoning":true,
                "supported_reasoning_efforts":["none","low","high","max"],
                "default_reasoning_effort":"high"
            },{"id":"other"}]),
            )
            .await;
            not_found(&listener, "brief", key).await;
        }
        let mut sent = vec![];
        for _ in 0..3 {
            let (mut socket, len) =
                read_request(&listener, "POST /gateway/v4/chat/completions", key).await;
            let mut payload = vec![0; len.unwrap()];
            socket.read_exact(&mut payload).await.unwrap();
            sent.push(serde_json::from_slice::<Value>(&payload).unwrap());
            write_response(&mut socket,"text/event-stream","data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await;
        }
        sent
    });
    let pre = preview(&d, &base, key, "Studio").await;
    let levels = json!(["none", "low", "high", "max"]);
    assert_eq!(pre["preview_models"][0]["reasoning_levels"], levels);
    let mut save_request = json!({"op":"save_provider","preview_id":pre["preview_id"],"key":key,
        "overrides":{"not-reviewed":{"tools":false}}});
    assert!(rpc(&d, save_request.clone()).await.is_err());
    save_request["overrides"] = json!({"brief":{"vision":true,"tools":false}});
    let saved = rpc(&d, save_request).await.unwrap();
    let id = saved["saved_provider"].as_str().unwrap();
    assert_eq!(saved["overrides"][id]["brief"]["vision"], true);
    let rows = rpc(&d, json!({"op":"connect","provider":id}))
        .await
        .unwrap();
    let row = &rows["models"][0];
    assert_eq!(row["reported"]["vision"], false);
    assert_eq!(row["vision"], true);
    assert_eq!(row["tools"], false);
    assert!(!d.connection_workspace_tools(id, "brief"));
    assert!(d.connection_workspace_tools(id, "other"));
    assert!(rows["models"][1].get("overrides").is_none());
    let started = rpc(
        &d,
        json!({"op":"start","provider":id,"model":"brief","cwd":workspace.path()}),
    )
    .await
    .unwrap();
    let sid = started["session_id"].as_str().unwrap();
    let attached = d.attach(&json!({"session_id":sid})).unwrap();
    assert_eq!(
        attached["reasoning"]["choices"],
        json!(["default", "none", "low", "high", "max"])
    );
    assert_eq!(attached["reasoning"]["override"], "default");
    assert_eq!(attached["reasoning"]["origin"], "reported");
    assert_eq!(
        attached["composer"]["inputs"]["vision"],
        json!({"value":true,"source":"person","sendable":true})
    );
    for bad in ["medium", "on", "bogus"] {
        assert!(d
            .reasoning_request(&json!({"session_id":sid,"effort":bad}))
            .await
            .is_err());
    }
    for (index, effort) in ["none", "default", "high"].into_iter().enumerate() {
        let reply = d
            .reasoning_request(&json!({"session_id":sid,"effort":effort}))
            .await
            .unwrap();
        assert_eq!(reply["override"], effort);
        let meta = d.open_client_journal(sid).unwrap().meta();
        let route = d.turn_route(sid, &meta, "brief").unwrap();
        assert!(ProviderClient::text_only_route(
            Some(&route.client),
            "brief"
        ));
        let mut engine = kepik_core::engine::Engine::new_with_workspace_and_provider(
            home.path(),
            sid,
            workspace.path(),
            route.client,
            "brief",
        )
        .unwrap()
        .with_session_effort(meta["reasoning_effort"].as_str());
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            engine.chat_events(&format!("Request {index}"), |_| {}),
        )
        .await
        .unwrap()
        .unwrap();
    }
    let sent = server.await.unwrap();
    assert_eq!(sent[0]["reasoning_effort"], "none");
    assert!(sent[1].get("reasoning_effort").is_none());
    assert_eq!(sent[2]["reasoning_effort"], "high");
    assert!(sent.iter().all(|body| body.get("tools").is_none()));
    let edit = json!({"op":"set_model_override","provider":id,"model":"brief","session_id":sid,
        "override":{"vision":null,"tools":null,"reasoning_levels":["low","minimal"]}});
    assert!(d.settings_request(&edit).await.is_err());
    assert!(d.providers_request(&edit).await.is_err());
    let changed = rpc(&d, edit).await.unwrap();
    assert_eq!(changed["row"]["vision"], false);
    assert_eq!(changed["row"]["tools"], true);
    assert_eq!(changed["reasoning"]["override"], "default");
    assert_eq!(changed["reasoning"]["origin"], "manual");
    assert_eq!(changed["composer"]["inputs"]["vision"]["source"], "service");
    let restarted = paired(home.path());
    let after = restarted.attach(&json!({"session_id":sid})).unwrap();
    assert_eq!(
        after["reasoning"]["choices"],
        json!(["default", "minimal", "low"])
    );
    assert_eq!(after["composer"]["inputs"]["vision"]["value"], false);
    let clear = rpc(
        &restarted,
        json!({"op":"set_model_override","provider":id,"model":"brief","session_id":sid,
        "override":{"reasoning_levels":null}}),
    )
    .await
    .unwrap();
    assert_eq!(clear["reasoning"]["levels"], levels);
    assert_eq!(clear["reasoning"]["origin"], "reported");
    assert_eq!(clear["reasoning"]["override"], "high");
    assert!(clear["row"].is_null());
}

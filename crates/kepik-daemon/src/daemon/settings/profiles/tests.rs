use super::super::tests::paired;
use super::*;
use tempfile::tempdir;

fn login() -> Credential {
    Credential::ChatGpt(Account::fixture())
}

fn other_login() -> Credential {
    Credential::ChatGpt(Account::other_fixture())
}

fn key_pool() -> Pool {
    let mut pool = Pool::legacy(Credential::Key("fixture-one".into()));
    pool.add(Credential::Key("fixture-two".into()), None)
        .unwrap();
    pool.select(pool.accounts[0].id).unwrap();
    pool
}

fn selector(store: &Arc<Accounts>, provider: &str, pool: &Pool) -> Selection {
    Selection {
        store: store.clone(),
        provider: provider.into(),
        model: "fixture-model".into(),
        revision: pool.revision,
        ids: pool.accounts.iter().map(|p| (p.number, p.id)).collect(),
    }
}

#[test]
fn profiles_keep_stable_labels_for_same_email_and_reauthorize_only_the_selected_registration() {
    let mut pool = Pool::legacy(login());
    let first = pool.active.unwrap();
    let label = pool.current().unwrap().label();
    assert!(pool.enable(true).is_err());
    pool.add(other_login(), None).unwrap();
    let second = pool.active.unwrap();
    assert_ne!(first, second);
    assert_ne!(label, pool.current().unwrap().label());
    assert!(pool.add(login(), None).is_err());
    assert_eq!(pool.active, Some(second));
    assert!(!pool.auto_switch);
    pool.enable(true).unwrap();
    assert!(pool.disconnect(first, true).is_err());
    pool.disconnect(first, false).unwrap();
    assert!(!pool.auto_switch);
    assert_eq!(pool.active, Some(second));
    assert!(pool.select(first).is_err());
    assert!(pool.add(other_login(), Some(first)).is_err());
    assert!(pool.get(second).unwrap().account().unwrap().valid());
    pool.add(login(), Some(first)).unwrap();
    assert_eq!(pool.active, Some(first));
    assert_eq!(pool.current().unwrap().label(), label);
    assert_eq!(pool.accounts.len(), 2);
    pool.disconnect(first, false).unwrap();
    assert!(pool.current().is_none());
    assert!(pool.get(second).unwrap().account().unwrap().valid());
    pool.disconnect(first, true).unwrap();
    assert_eq!(pool.accounts.len(), 1);
    assert_eq!(pool.accounts[0].number, 2);
    pool.add(login(), None).unwrap();
    assert_eq!(pool.current().unwrap().number, 3);
}

#[test]
fn profiles_pause_attempted_accounts_until_explicit_reselection() {
    let mut pool = key_pool();
    pool.add(Credential::Key("third".into()), None).unwrap();
    let ids = pool.accounts.iter().map(|p| p.id).collect::<Vec<_>>();
    assert!(pool.advance("go", ids[2]).is_err());
    pool.enable(true).unwrap();
    pool.advance("go", ids[2]).unwrap();
    assert_eq!(pool.active, Some(ids[0]));
    assert!(pool.advance("go", ids[2]).is_err());
    assert_eq!(pool.active, Some(ids[0]));
    pool.advance("go", ids[0]).unwrap();
    assert_eq!(pool.active, Some(ids[1]));
    pool.advance("go", ids[1]).unwrap();
    assert!(pool.accounts.iter().all(|p| p.exhausted));
    assert!(pool.current().unwrap().authorization("go").is_none());
    pool.select(ids[2]).unwrap();
    assert_eq!(pool.active, Some(ids[2]));
    assert!(
        pool.accounts[0].exhausted && pool.accounts[1].exhausted && !pool.accounts[2].exhausted
    );
}

#[test]
fn profiles_skip_wrong_plan_and_invalid_credentials() {
    let mut pool = Pool::legacy(Credential::Key("sk-cp-first".into()));
    pool.add(Credential::Key("sk-api-not-eligible".into()), None)
        .unwrap();
    pool.add(Credential::Key("sk-cp-third".into()), None)
        .unwrap();
    pool.select(pool.accounts[0].id).unwrap();
    pool.enable(true).unwrap();
    pool.advance("minimax-plan", pool.active.unwrap()).unwrap();
    assert_eq!(pool.current().unwrap().number, 3);

    let mut chat = Pool::legacy(login());
    chat.add(other_login(), None).unwrap();
    chat.enable(true).unwrap();
    chat.accounts[0].credential = Credential::ChatGpt(Account::fixture().signed_out());
    chat.advance("chatgpt", chat.active.unwrap()).unwrap();
    assert!(chat.current().unwrap().exhausted);
}

#[tokio::test]
async fn profiles_actions_require_pairing_exact_route_and_opaque_id() {
    let root = tempdir().unwrap();
    let d = paired(root.path());
    let pool = key_pool();
    let first = pool.accounts[0].id;
    let second = pool.accounts[1].id;
    let store = &d.settings.accounts;
    store
        .state
        .lock()
        .unwrap()
        .pools
        .insert("go".into(), pool.clone());
    store.fixture("openai", Some(Credential::Key("other-api".into())));
    store.fixture("chatgpt", Some(login()));
    let initial = d.settings.account_info();
    let status = initial.to_string();
    for secret in [
        "fixture-one",
        "fixture-two",
        "other-api",
        "fixture-access",
        "fixture-refresh",
        "fixture-client",
        "fixture-binding",
    ] {
        assert!(!status.contains(secret));
    }
    let list = &initial["profiles"]["go"]["accounts"];
    assert_eq!(list[0]["id"], json!(first));
    assert_eq!(list[1]["label"], "#2");
    assert_eq!(list[0]["active"], true);
    for op in [
        "save_key",
        "add_account",
        "select_account",
        "auto_switch",
        "remove_account",
        "sign_out",
    ] {
        let request = json!({"op":op,"provider":"go","key":"third","account_id":second,"enabled":true,"control":"unpaired"});
        assert!(d.settings_request(&request).await.is_err());
    }
    for request in [
        json!({"op":"select_account","provider":"go"}),
        json!({"op":"select_account","provider":"go","account_id":"#2"}),
        json!({"op":"select_account","provider":"openai","account_id":second}),
        json!({"op":"remove_account","provider":"go","account_id":Uuid::new_v4()}),
        json!({"op":"remove_account","provider":"chatgpt","account_id":initial["profiles"]["chatgpt"]["accounts"][0]["id"]}),
        json!({"op":"auto_switch","provider":"go","enabled":"true"}),
        json!({"op":"auto_switch","provider":"chatgpt","enabled":true}),
        json!({"op":"save_key","provider":"go","key":"fixture-one"}),
        json!({"op":"save_key","provider":"go","key":"third","account_id":second}),
        json!({"op":"add_account","provider":"openai"}),
        json!({"op":"add_account","provider":"chatgpt","account_id":second}),
        json!({"op":"sign_out","provider":"chatgpt"}),
    ] {
        let mut p = request;
        p["control"] = json!("test-ui");
        assert!(d.settings_request(&p).await.is_err(), "{}", p["op"]);
    }
    assert_eq!(store.pool("go").unwrap().public(), pool.public());
    assert_eq!(d.settings.saved("openai").as_deref(), Some("other-api"));
    assert!(d.settings.account_info()["connected"].as_bool().unwrap());
}

#[test]
fn profiles_reject_unreadable_vault_without_overwriting_or_selecting_another_key() {
    let root = tempdir().unwrap();
    let file = root.path().join("account-keys.dpapi");
    std::fs::write(&file, b"invalid-ciphertext").unwrap();
    let store = Accounts::new(root.path());
    assert!(store.pool("go").is_err());
    assert!(store.edit("go").is_err());
    assert!(store.snapshot().1);
    assert_eq!(std::fs::read(file).unwrap(), b"invalid-ciphertext");
}

#[test]
fn profiles_parallel_refusals_choose_the_same_account_without_downgrading_consent() {
    let root = tempdir().unwrap();
    let store = Accounts::new(root.path());
    let mut pool = Pool::legacy(login());
    pool.add(other_login(), None).unwrap();
    pool.select(pool.accounts[0].id).unwrap();
    let publish = |p: &Pool| {
        store
            .state
            .lock()
            .unwrap()
            .pools
            .insert("chatgpt".into(), p.clone());
    };
    let plan = Some(AccountLimit::ChatGptAllowance);
    publish(&pool);
    let old = selector(&store, "chatgpt", &pool);
    assert!(matches!(
        old.resolve(1, "fixture-model", plan),
        AccountChoice::Keep
    ));
    pool.enable(true).unwrap();
    publish(&pool);
    assert!(matches!(
        old.resolve(1, "fixture-model", plan),
        AccountChoice::Keep
    ));
    let live = selector(&store, "chatgpt", &pool);
    for (model, reason) in [
        ("other", plan),
        ("fixture-model", Some(AccountLimit::CreditBalance)),
        ("fixture-model", Some(AccountLimit::OpenRouterCredits)),
    ] {
        assert!(matches!(
            live.resolve(1, model, reason),
            AccountChoice::Keep
        ));
    }
    assert_eq!(store.pool("chatgpt").unwrap().active, pool.active);
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                assert!(matches!(
                    live.resolve(1,"fixture-model",plan),
                    AccountChoice::Use{number:2, ref api_key} if api_key=="second-access"
                ))
            });
        }
    });
    let updated = store.pool("chatgpt").unwrap();
    assert!(updated.accounts[0].exhausted && !updated.accounts[1].exhausted);
    assert!(matches!(
        live.resolve(1, "fixture-model", None),
        AccountChoice::Use { number: 2, .. }
    ));
    assert!(matches!(
        live.resolve(2, "fixture-model", plan),
        AccountChoice::Stop
    ));
    assert!(store
        .pool("chatgpt")
        .unwrap()
        .accounts
        .iter()
        .all(|p| p.exhausted));
    assert!(matches!(
        live.resolve(1, "fixture-model", None),
        AccountChoice::Stop
    ));
}

#[test]
fn profiles_cannot_switch_after_explicit_manual_selection_or_revocation() {
    let root = tempdir().unwrap();
    let store = Accounts::new(root.path());
    let mut pool = key_pool();
    pool.enable(true).unwrap();
    let prior = selector(&store, "go", &pool);
    pool.select(pool.accounts[1].id).unwrap();
    store
        .state
        .lock()
        .unwrap()
        .pools
        .insert("go".into(), pool.clone());
    assert!(matches!(
        prior.resolve(1, "fixture-model", None),
        AccountChoice::Stop
    ));
    assert!(matches!(
        prior.resolve(1, "fixture-model", Some(AccountLimit::CreditBalance)),
        AccountChoice::Keep
    ));
    let selected = selector(&store, "go", &pool);
    pool.disconnect(pool.active.unwrap(), true).unwrap();
    store.state.lock().unwrap().pools.insert("go".into(), pool);
    assert!(matches!(
        selected.resolve(2, "fixture-model", None),
        AccountChoice::Stop
    ));
}

#[test]
#[ignore = "requires Windows DPAPI or WSL interop"]
fn profiles_legacy_slots_share_the_same_sign_out_lock_before_first_update() {
    let root = tempdir().unwrap();
    let home = root.path();
    vault::save(home, "chatgpt", &Account::fixture()).unwrap();
    let before = vault::revision(home, "chatgpt").unwrap();
    let a = Accounts::new(home);
    let b = Accounts::new(home);
    let first = a.pool("chatgpt").unwrap().active.unwrap();
    let second = b.pool("chatgpt").unwrap().active.unwrap();
    let retiring = vault::try_lock(home, &format!("sign-out-{first}")).unwrap();
    assert!(b.pool("chatgpt").is_err());
    drop(retiring);
    assert_eq!(first, second);
    assert_eq!(vault::revision(home, "chatgpt").unwrap(), before);
    // The first refresh upgrades storage. The other launcher must still
    // recognize the original registration when its wait completes.
    let mut edit = a.edit("chatgpt").unwrap();
    edit.pool.get_mut(first).unwrap().credential = login();
    edit.commit().unwrap();
    assert_ne!(vault::revision(home, "chatgpt").unwrap(), before);
    assert_eq!(b.pool("chatgpt").unwrap().active, Some(second));
}

#[tokio::test]
#[ignore = "requires Windows DPAPI or WSL interop"]
async fn profiles_legacy_slots_migrate_per_provider_and_survive_restart_without_plaintext() {
    let root = tempdir().unwrap();
    let home = root.path();
    vault::save(
        home,
        "keys",
        &BTreeMap::from([("go", "synthetic-first"), ("openai", "synthetic-api")]),
    )
    .unwrap();
    vault::save(home, "chatgpt", &Account::fixture()).unwrap();
    vault::save(home, "openrouter", &("binding", "synthetic-router")).unwrap();
    let unpaired = super::super::Settings::new(home, None);
    assert!(unpaired.account_info()["profiles"]
        .as_object()
        .unwrap()
        .is_empty());
    let d = paired(home);
    let status = d.settings.account_info();
    let first = status["profiles"]["go"]["accounts"][0]["id"].clone();
    assert!(first.is_string());
    let chat = status["profiles"]["chatgpt"]["accounts"][0]["id"].clone();
    let add = json!({"op":"save_key","provider":"go","key":"synthetic-second","control":"test-ui"});
    let info = d.settings_request(&add).await.unwrap();
    let second = info["profiles"]["go"]["accounts"][1]["id"].clone();
    assert_ne!(first, second);
    assert_eq!(d.settings.saved("go").as_deref(), Some("synthetic-second"));
    let manual = json!({"op":"connect","provider":"go","model":"fixture","control":"test-ui"});
    d.settings_request(&manual).await.unwrap();
    let select =
        json!({"op":"select_account","provider":"go","account_id":first,"control":"test-ui"});
    d.settings_request(&select).await.unwrap();
    assert!(d.settings.catalog.lock().unwrap().is_empty());
    let enable = json!({"op":"auto_switch","provider":"go","enabled":true,"control":"test-ui"});
    d.settings_request(&enable).await.unwrap();
    let mut edit = d.settings.accounts.edit("chatgpt").unwrap();
    edit.pool.add(other_login(), None).unwrap();
    edit.pool.enable(true).unwrap();
    edit.commit().unwrap();
    let mut router = d.settings.accounts.edit("openrouter").unwrap();
    router
        .pool
        .add(Credential::Key("synthetic-linked".into()), None)
        .unwrap();
    router.commit().unwrap();
    for entry in std::fs::read_dir(home).unwrap().flatten() {
        if entry.path().is_file() {
            let bytes = std::fs::read(entry.path()).unwrap();
            for label in [
                "synthetic-",
                "fixture-access",
                "second-access",
                "second-refresh",
                "fixture-client",
            ] {
                assert!(!bytes.windows(label.len()).any(|w| w == label.as_bytes()));
            }
        }
    }
    drop(d);
    let d = paired(home);
    let status = d.settings.account_info();
    assert_eq!(status["profiles"]["chatgpt"]["accounts"][0]["id"], chat);
    assert_eq!(status["profiles"]["chatgpt"]["accounts"][1]["active"], true);
    assert_eq!(status["profiles"]["go"]["accounts"][0]["id"], first);
    assert_eq!(status["profiles"]["go"]["auto_switch"], true);
    assert_eq!(
        status["profiles"]["openrouter"]["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(d.settings.saved("go").as_deref(), Some("synthetic-first"));
    assert_eq!(
        d.settings.saved("openrouter").as_deref(),
        Some("synthetic-linked")
    );
    let active = d.settings.accounts.pool("go").unwrap();
    let selected = selector(&d.settings.accounts, "go", &active);
    assert!(
        matches!(selected.resolve(1,"fixture-model",Some(AccountLimit::CreditBalance)),
        AccountChoice::Use{number:2, ref api_key} if api_key=="synthetic-second")
    );
    let other = paired(home);
    assert_eq!(
        other.settings.saved("go").as_deref(),
        Some("synthetic-second")
    );
    assert_eq!(
        other.settings.account_info()["profiles"]["go"]["accounts"][0]["exhausted"],
        true
    );
    other.settings_request(&select).await.unwrap();
    assert_eq!(d.settings.saved("go").as_deref(), Some("synthetic-first"));
    let remove =
        json!({"op":"remove_account","provider":"go","account_id":second,"control":"test-ui"});
    d.settings_request(&remove).await.unwrap();
    assert!(other.settings_request(&remove).await.is_err());
    let final_state = paired(home);
    assert_eq!(
        final_state.settings.saved("go").as_deref(),
        Some("synthetic-first")
    );
    assert_eq!(
        final_state.settings.saved("openai").as_deref(),
        Some("synthetic-api")
    );
    assert_eq!(
        final_state.settings.account_info()["profiles"]["go"]["auto_switch"],
        false
    );
    assert_eq!(
        final_state.settings.account_info()["profiles"]["go"]["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn profiles_openrouter_requires_an_explicit_router_balance_refusal() {
    let root = tempdir().unwrap();
    let store = Accounts::new(root.path());
    let mut pool = key_pool();
    pool.enable(true).unwrap();
    store
        .state
        .lock()
        .unwrap()
        .pools
        .insert("openrouter".into(), pool.clone());
    let choice = selector(&store, "openrouter", &pool);
    for reason in [AccountLimit::ChatGptAllowance, AccountLimit::CreditBalance] {
        assert!(matches!(
            choice.resolve(1, "fixture-model", Some(reason)),
            AccountChoice::Keep
        ));
    }
    assert_eq!(store.pool("openrouter").unwrap().active, pool.active);
    assert!(matches!(
        choice.resolve(1, "fixture-model", Some(AccountLimit::OpenRouterCredits)),
        AccountChoice::Use { number: 2, .. }
    ));
}

#[test]
fn profiles_separate_launchers_serialize_refresh_but_do_not_lock_unrelated_providers() {
    let root = tempdir().unwrap();
    let a = Accounts::new(root.path());
    let b = Accounts::new(root.path());
    let guard = a.edit("chatgpt").unwrap();
    assert!(b.edit("chatgpt").is_err());
    assert!(b.edit("go").is_ok());
    drop(guard);
    assert!(b.edit("chatgpt").is_ok());
}

#[tokio::test]
async fn profiles_catalog_belongs_to_the_login_that_fetched_it() {
    let root = tempdir().unwrap();
    let cwd = tempdir().unwrap();
    let d = paired(root.path());
    d.settings.fixture_key("go", "synthetic");
    let connect = json!({"op":"connect","provider":"go","model":"fixture","control":"test-ui"});
    let start = json!({"op":"start","provider":"go","model":"fixture","cwd":cwd.path(),"control":"test-ui"});
    d.settings_request(&connect).await.unwrap();
    // Another launcher can change the active login without touching this
    // daemon's in-memory catalog, even when both accounts use the same model.
    let mut pool = d.settings.accounts.pool("go").unwrap();
    pool.add(Credential::Key("second-synthetic".into()), None)
        .unwrap();
    d.settings
        .accounts
        .state
        .lock()
        .unwrap()
        .pools
        .insert("go".into(), pool);
    assert!(d
        .settings_request(&start)
        .await
        .unwrap_err()
        .to_string()
        .contains("refresh its models"));
    assert!(d.sessions().is_empty());
    d.settings_request(&connect).await.unwrap();
    d.settings_request(&start).await.unwrap();
    assert_eq!(d.sessions().len(), 1);
}

#[tokio::test]
async fn profiles_paused_account_cannot_use_a_stale_catalog_even_with_the_same_id() {
    let root = tempdir().unwrap();
    let cwd = tempdir().unwrap();
    let d = paired(root.path());
    d.settings.fixture_key("go", "synthetic");
    let connect = json!({"op":"connect","provider":"go","model":"fixture","control":"test-ui"});
    d.settings_request(&connect).await.unwrap();
    let mut pool = d.settings.accounts.pool("go").unwrap();
    pool.accounts[0].exhausted = true;
    d.settings
        .accounts
        .state
        .lock()
        .unwrap()
        .pools
        .insert("go".into(), pool);
    let start = json!({"op":"start","provider":"go","model":"fixture","cwd":cwd.path(),"control":"test-ui"});
    assert!(d
        .settings_request(&start)
        .await
        .unwrap_err()
        .to_string()
        .contains("paused"));
    assert!(d
        .settings_request(&connect)
        .await
        .unwrap_err()
        .to_string()
        .contains("paused"));
    assert!(d.sessions().is_empty());
}

#[test]
fn profiles_do_not_trigger_browser_sign_in_when_no_grant_exists() {
    let store = Accounts::default();
    assert!(!store.renewal_pending());
}

#[tokio::test]
async fn profiles_renewal_wait_observes_only_the_original_login() {
    let root = tempdir().unwrap();
    // No refresh worker or HTTP. Emulate completion by a second launcher.
    for changed in [false, true] {
        let store = Accounts {
            home: root.path().into(),
            ..Default::default()
        };
        let mut expired = Account::fixture();
        expired.access.clear();
        store.fixture("chatgpt", Some(Credential::ChatGpt(expired)));
        assert!(store.renewal_pending());
        let complete = async {
            store.wake_refresh.notified().await;
            let mut state = store.state.lock().unwrap();
            let pool = state.pools.get_mut("chatgpt").unwrap();
            if changed {
                pool.add(other_login(), None).unwrap();
            } else {
                pool.accounts[0].credential = login();
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(store.await_renewal(), complete)
        })
        .await
        .unwrap();
        assert_eq!(result.is_err(), changed);
    }
}

#[test]
fn profiles_revocation_stops_only_the_retiring_grant_before_the_server_replies() {
    let root = tempdir().unwrap();
    let store = Accounts::new(root.path());
    store.fixture("chatgpt", Some(login()));
    store.fixture("go", Some(Credential::Key("fixture".into())));
    let pool = store.pool("chatgpt").unwrap();
    let selection = selector(&store, "chatgpt", &pool);
    let active = pool.active.unwrap();
    let others = vault::try_lock(root.path(), &format!("sign-out-{}", Uuid::new_v4())).unwrap();
    assert!(matches!(
        selection.resolve(1, "fixture-model", None),
        AccountChoice::Use { number: 1, .. }
    ));
    let retiring = vault::try_lock(root.path(), &format!("sign-out-{active}")).unwrap();
    assert!(matches!(
        selection.resolve(1, "fixture-model", None),
        AccountChoice::Stop
    ));
    assert!(store.pool("go").unwrap().current().is_some());
    drop((retiring, others));
    assert!(matches!(
        selection.resolve(1, "fixture-model", None),
        AccountChoice::Use { number: 1, .. }
    ));
}

#[tokio::test]
async fn profiles_vault_warning_preserves_remote_revocation_instructions() {
    let root = tempdir().unwrap();
    let d = paired(root.path());
    d.settings.fixture_key("openrouter", "synthetic");
    let id = d
        .settings
        .accounts
        .pool("openrouter")
        .unwrap()
        .active
        .unwrap();
    d.settings
        .accounts
        .state
        .lock()
        .unwrap()
        .temporary
        .insert("keys");
    let req =
        json!({"op":"remove_account","provider":"openrouter","control":"test-ui","account_id":id});
    let status = d.settings_request(&req).await.unwrap();
    let notice = status["notice"].as_str().unwrap();
    assert!(notice.contains("Revoke the key at openrouter.ai/settings/keys"));
    assert!(notice.contains("Vault unavailable"));
}

#[tokio::test]
async fn profiles_real_selector_routes_only_the_refused_request_and_keeps_the_next_turn() {
    use crate::daemon::native_route_fixture_tests::{read_request, write_response};
    use kepik_core::provider::ProviderProtocol;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    let root = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let d = paired(root.path());
    let store = &d.settings.accounts;
    let mut pool = Pool::legacy(login());
    pool.add(other_login(), None).unwrap();
    pool.select(pool.accounts[0].id).unwrap();
    store
        .state
        .lock()
        .unwrap()
        .pools
        .insert("chatgpt".into(), pool.clone());
    let consent =
        json!({"op":"auto_switch","provider":"chatgpt","control":"test-ui","enabled":true});
    assert_eq!(
        d.settings_request(&consent).await.unwrap()["profiles"]["chatgpt"]["auto_switch"],
        true
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let service = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for (index, token) in ["fixture-access", "second-access", "second-access"]
            .iter()
            .enumerate()
        {
            let (mut socket, len) = read_request(&listener, "POST /v1/responses", token).await;
            let mut payload = vec![0; len.unwrap()];
            socket.read_exact(&mut payload).await.unwrap();
            let request: Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(request["model"], "fixture-model");
            assert_eq!(request["store"], false);
            bodies.push(request);
            let body = if index == 0 {
                format!(
                    "data: {}\n\n",
                    json!({"type":"response.failed","response":{
                        "status":"failed","error":{"code":kepik_types::CHATGPT_USAGE_LIMIT}
                    }})
                )
            } else {
                format!(
                    "data: {}\n\ndata: {}\n\n",
                    json!({"type":"response.output_text.delta","delta":"Done."}),
                    json!({"type":"response.completed","response":{"status":"completed","output":[]}})
                )
            };
            write_response(&mut socket, "text/event-stream", &body).await;
        }
        bodies
    });
    let session = "profiles-loopback";
    let mut journal = kepik_core::journal::Journal::new(root.path(), session).unwrap();
    journal
        .emit(
            "meta",
            json!({"cwd":workspace.path(),"model":"fixture-model","connection":"chatgpt"}),
        )
        .unwrap();
    drop(journal);
    for prompt in ["First request", "Next turn"] {
        let pool = store.pool("chatgpt").unwrap();
        let key = &pool.current().unwrap().account().unwrap().access;
        let client =
            ProviderClient::with_direct_protocol(&origin, key, ProviderProtocol::OpenAiResponses)
                .unwrap()
                .with_stateless_tools(Default::default());
        let client = store
            .bind(client, "chatgpt", "fixture-model", &pool)
            .unwrap();
        let mut engine = kepik_core::engine::Engine::new_with_workspace_and_provider(
            root.path(),
            session,
            workspace.path(),
            client,
            "fixture-model",
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(30), engine.chat_events(prompt, |_| {}))
            .await
            .unwrap()
            .unwrap();
    }
    let bodies = tokio::time::timeout(Duration::from_secs(5), service)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bodies[0]["input"], bodies[1]["input"]);
    assert!(bodies[2]["input"].to_string().contains("Next turn"));
    let status = d.settings.account_info();
    let profiles = &status["profiles"]["chatgpt"]["accounts"];
    assert_eq!(profiles[0]["exhausted"], true);
    assert_eq!(profiles[1]["active"], true);
    let rows = d.open_client_journal(session).unwrap().read_all().unwrap();
    assert_eq!(rows.iter().filter(|e| e.kind() == Some("user")).count(), 2);
    assert_eq!(
        rows.iter().filter(|e| e.kind() == Some("turn_end")).count(),
        2
    );
    assert_eq!(
        rows.iter()
            .filter(|e| e.kind() == Some("note")
                && e.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.contains("account #2")))
            .count(),
        1
    );
    let trace = format!("{rows:?}");
    for forbidden in [
        "fixture-access",
        "second-access",
        "fixture-client",
        "second-client",
        "fixture-refresh",
        "second-refresh",
    ] {
        assert!(!trace.contains(forbidden));
    }
}

#[test]
fn profiles_every_named_provider_keeps_parallel_accounts_and_their_own_switch_policy() {
    let mut named = BTreeSet::new();
    for id in ["chatgpt", "openrouter", "openai", "google", "anthropic"]
        .into_iter()
        .chain(presets::PRESETS.iter().map(|p| p.id))
    {
        assert!(named.insert(id));
        if !matches!(id, "chatgpt" | "openrouter") {
            assert!(presets::key_name(id).is_some());
        }
        let prefix = match id {
            "minimax-plan" => "sk-cp-",
            "alibaba-plan" | "qwen-plan" => "sk-sp-",
            "scnet" => "sk-tp-",
            _ => "test-",
        };
        let mut pool = Pool::default();
        for n in 1..=2 {
            let item = match (id, n) {
                ("chatgpt", 1) => login(),
                ("chatgpt", _) => other_login(),
                _ => Credential::Key(format!("{prefix}fixture-{n}")),
            };
            pool.add(item, None).unwrap();
        }
        let current = pool.active.unwrap();
        assert!(
            pool.advance(id, current).is_err(),
            "{id} switched without consent"
        );
        pool.enable(true).unwrap();
        pool.advance(id, current).unwrap();
        assert_eq!(pool.active, Some(pool.accounts[0].id), "{id}");
        assert!(pool.accounts[1].exhausted);
        assert!(pool.current().unwrap().authorization(id).is_some(), "{id}");
        assert!(!pool.public().to_string().contains("fixture-2"));
        if id != "chatgpt" {
            pool.disconnect(current, true).unwrap();
            assert!(!pool.auto_switch);
        }
    }
    assert_eq!(named.len(), presets::PRESETS.len() + 5);
}

#[test]
fn pool_advance_skips_already_exhausted_account_and_picks_healthy_account() {
    let mut pool = Pool::default();
    pool.add(Credential::Key("test-1".into()), None).unwrap();
    pool.add(Credential::Key("test-2".into()), None).unwrap();
    pool.add(Credential::Key("test-3".into()), None).unwrap();
    pool.enable(true).unwrap();

    // [#1 (exhausted), #2 (healthy), #3 (active -> hits limit)]
    pool.accounts[0].exhausted = true;
    let id1 = pool.accounts[0].id;
    let id2 = pool.accounts[1].id;
    let id3 = pool.accounts[2].id;
    pool.active = Some(id3);

    pool.advance("openai", id3).unwrap();
    assert_eq!(pool.active, Some(id2));
    assert_ne!(pool.active, Some(id1));
    assert!(pool.accounts[0].exhausted);
    assert!(!pool.accounts[1].exhausted);
    assert!(pool.accounts[2].exhausted);
}

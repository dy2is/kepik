use super::*;

fn member(id: &str, label: &str, active: bool, connected: bool) -> Value {
    json!({"id":id, "label":label, "active":active, "connected":connected, "exhausted":false})
}

fn status(provider: &str) -> Value {
    let mut result = json!({
        "connected":provider == "chatgpt", "account":"Personal", "router":provider == "openrouter",
        "presets":[{"id":"studio", "label":"Studio API"}], "keys":[provider], "saved":[provider],
        "profiles":{}
    });
    result["profiles"][provider] = json!({
        "accounts":[member("opaque-a", "Personal #1", true, true),
                    member("opaque-b", "Work #2", false, true)],
        "auto_switch": false
    });
    result
}

fn focus(s: &mut Settings, label: &str) {
    let rows = s.rows();
    let i = rows
        .iter()
        .position(|row| row.label == label)
        .unwrap_or_else(|| {
            panic!(
                "Missing {label} in {:?}",
                rows.iter().map(|r| &r.label).collect::<Vec<_>>()
            )
        });
    key(s, KeyCode::Home);
    for _ in 0..i {
        key(s, KeyCode::Down);
    }
}

fn choose(s: &mut Settings, label: &str) -> Action {
    focus(s, label);
    key(s, KeyCode::Enter)
}

fn expect_request(action: Action, expected: Value) {
    let Action::Request(request) = action else {
        panic!("Expected {expected}")
    };
    assert_eq!(request, expected);
}

fn open(s: &mut Settings, result: &Value, label: &str) {
    s.update(result);
    expect_request(choose(s, label), json!({"op":"status"}));
    s.update(result);
}

#[test]
fn google_account_hint_does_not_claim_a_text_only_connection() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    s.update(&status("openai"));
    let row = s
        .rows()
        .into_iter()
        .find(|r| r.label == "Google Gemini API")
        .unwrap();
    assert!(row.hint.contains("GEMINI_API_KEY"));
    assert!(!row.hint.contains("Text chat only"));
}

#[test]
fn chatgpt_plan_groups_usage_accounts_and_models_with_a_stable_back_path() {
    let mut s = Settings::new(Prefs::default(), "Using ChatGPT plan".into(), 120, true);
    let mut result = status("chatgpt");
    s.update(&result);
    let labels: Vec<_> = s.rows().into_iter().map(|r| r.label).collect();
    assert_eq!(
        labels
            .iter()
            .filter(|label| label.contains("ChatGPT"))
            .count(),
        1
    );
    assert!(!labels
        .iter()
        .any(|label| label == "Manage usage" || label.contains("Sign out")));
    for c in "chatgpt".chars() {
        key(&mut s, KeyCode::Char(c));
    }
    expect_request(click(&mut s, 12, 6), json!({"op":"status"}));
    result["profiles"]["chatgpt"]["accounts"][0]["active"] = json!(false);
    result["profiles"]["chatgpt"]["accounts"][1]["active"] = json!(true);
    s.update(&result);
    assert!(s
        .rows()
        .iter()
        .any(|r| r.label == "Work #2" && r.value == "Active"));
    expect_request(
        choose(&mut s, "Manage usage"),
        json!({"op":"connect","provider":"usage"}),
    );
    s.update(&result);
    expect_request(
        choose(&mut s, "Add account"),
        json!({"op":"add_account","provider":"chatgpt"}),
    );
    s.update(&result);
    expect_request(
        choose(&mut s, "Models"),
        json!({"op":"connect","provider":"chatgpt"}),
    );
    let mut models = result.clone();
    models["models"] = json!([{"id":"one"}, {"id":"two"}]);
    s.update(&models);
    key(&mut s, KeyCode::Char('t'));
    expect_request(
        key(&mut s, KeyCode::Enter),
        json!({"op":"start","provider":"chatgpt","model":"two"}),
    );
    key(&mut s, KeyCode::Esc);
    assert_eq!(s.rows().len(), 2);
    key(&mut s, KeyCode::Esc);
    assert!(s.rows().iter().any(|r| r.label == "Manage usage"));
    key(&mut s, KeyCode::Esc);
    assert_eq!(s.query, "chatgpt");
    assert_eq!(s.rows().len(), 1);
    key(&mut s, KeyCode::Esc);
    assert!(matches!(key(&mut s, KeyCode::Esc), Action::Close));
}

#[test]
fn chatgpt_sign_out_keeps_the_account_until_explicit_removal() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    let mut result = status("chatgpt");
    open(&mut s, &result, "ChatGPT plan");
    assert!(matches!(choose(&mut s, "Personal #1"), Action::None));
    assert!(!s.rows().iter().any(|r| r.label == "Remove account"));
    assert!(matches!(choose(&mut s, "Sign out"), Action::None));
    assert!(matches!(key(&mut s, KeyCode::Enter), Action::None)); // Cancel is the default.
    choose(&mut s, "Sign out");
    expect_request(
        choose(&mut s, "Sign out"),
        json!({"op":"sign_out","provider":"chatgpt","account_id":"opaque-a"}),
    );
    result["connected"] = json!(false);
    result["profiles"]["chatgpt"]["accounts"][0] = member("opaque-a", "Personal #1", false, false);
    result["profiles"]["chatgpt"]["accounts"]
        .as_array_mut()
        .unwrap()
        .reverse();
    s.update(&result);
    assert!(!s.rows().iter().any(|r| r.label == "Models"));
    choose(&mut s, "Personal #1");
    assert!(!s
        .rows()
        .iter()
        .any(|r| r.label == "Sign out" || r.label == "Use account"));
    expect_request(
        choose(&mut s, "Reconnect"),
        json!({"op":"add_account","provider":"chatgpt","account_id":"opaque-a"}),
    );
    s.update(&result);
    choose(&mut s, "Personal #1");
    choose(&mut s, "Remove account");
    expect_request(
        choose(&mut s, "Remove account"),
        json!({"op":"remove_account","provider":"chatgpt","account_id":"opaque-a"}),
    );
    s.update(&result);
    choose(&mut s, "Work #2");
    expect_request(
        choose(&mut s, "Use account"),
        json!({"op":"select_account","provider":"chatgpt","account_id":"opaque-b"}),
    );
}

#[test]
fn switching_requires_two_connected_accounts_and_explicit_consent_for_each_provider() {
    for (provider, label) in [
        ("chatgpt", "ChatGPT plan"),
        ("openrouter", "OpenRouter"),
        ("openai", "OpenAI API"),
        ("google", "Google Gemini API"),
        ("anthropic", "Anthropic API"),
        ("studio", "Studio API"),
    ] {
        let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
        let mut result = status(provider);
        result["profiles"][provider]["accounts"][1]["connected"] = json!(false);
        open(&mut s, &result, label);
        assert!(matches!(
            choose(&mut s, "Auto-switch accounts"),
            Action::None
        ));
        result["profiles"][provider]["accounts"][1]["connected"] = json!(true);
        s.update(&result);
        expect_request(
            choose(&mut s, "Auto-switch accounts"),
            json!({"op":"auto_switch","provider":provider,"enabled":true}),
        );
        assert_eq!(s.rows()[s.index].toggle, Some(false)); // Wait for daemon confirmation.
        result["profiles"][provider]["auto_switch"] = json!(true);
        result["profiles"][provider]["accounts"][0]["exhausted"] = json!(true);
        s.update(&result);
        assert_eq!(
            s.rows()
                .iter()
                .find(|r| r.label == "Auto-switch accounts")
                .unwrap()
                .toggle,
            Some(true)
        );
        assert!(!s.rows().iter().any(|r| r.label == "Models"));
        expect_request(
            choose(&mut s, "Auto-switch accounts"),
            json!({"op":"auto_switch","provider":provider,"enabled":false}),
        );
        s.update(&result);
        assert!(s
            .rows()
            .iter()
            .any(|r| r.label == "Personal #1" && r.value == "Paused"));
        choose(&mut s, "Personal #1");
        expect_request(
            choose(&mut s, "Resume account"),
            json!({"op":"select_account","provider":provider,"account_id":"opaque-a"}),
        );
        s.update(&result);
        choose(&mut s, "Work #2");
        expect_request(
            choose(&mut s, "Use account"),
            json!({"op":"select_account","provider":provider,"account_id":"opaque-b"}),
        );
    }
}

#[test]
fn named_account_removal_and_masked_key_addition_never_replace_the_whole_provider() {
    for (provider, label) in [
        ("openrouter", "OpenRouter"),
        ("studio", "Studio API"),
        ("google", "Google Gemini API"),
    ] {
        let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
        let result = status(provider);
        open(&mut s, &result, label);
        if provider == "openrouter" {
            expect_request(
                choose(&mut s, "Add account"),
                json!({"op":"add_account","provider":provider}),
            );
        } else {
            choose(&mut s, "Add key");
            s.event(&Event::Paste("synthetic-value".into()), 80, 24);
            assert!(!format!("{s:?}").contains("synthetic-value"));
            let drawn = screen(&s, 80, 24, GlyphTier::Ascii);
            assert!(drawn.contains("****") && !drawn.contains("synthetic-value"));
            expect_request(
                key(&mut s, KeyCode::Enter),
                json!({"op":"save_key","provider":provider,"key":"synthetic-value"}),
            );
        }
        s.update(&result);
        choose(&mut s, "Work #2");
        assert!(matches!(choose(&mut s, "Remove account"), Action::None));
        key(&mut s, KeyCode::Esc);
        choose(&mut s, "Remove account");
        expect_request(
            choose(&mut s, "Remove account"),
            json!({"op":"remove_account","provider":provider,"account_id":"opaque-b"}),
        );
        s.update(&result);
        key(&mut s, KeyCode::Esc);
        focus(&mut s, label);
        assert!(
            !matches!(key(&mut s, KeyCode::Delete), Action::Request(v) if v["op"] == "forget_key")
        );
    }
}

#[test]
fn inactive_accounts_cannot_be_bypassed_by_a_custom_model_or_auto_switch() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    let mut result = status("studio");
    result["profiles"]["studio"]["accounts"][0]["active"] = json!(false);
    open(&mut s, &result, "Studio API");
    assert!(!s.rows().iter().any(|r| r.label == "Models"));
    assert!(matches!(
        choose(&mut s, "Auto-switch accounts"),
        Action::None
    ));
    key(&mut s, KeyCode::F(4));
    assert!(s.entry.is_none());
    key(&mut s, KeyCode::Esc);
    key(&mut s, KeyCode::F(4));
    assert!(s.entry.is_none());
    result["profiles"]["studio"]["accounts"][0]["active"] = json!(true);
    result["profiles"]["studio"]["accounts"][0]["exhausted"] = json!(true);
    s.update(&result);
    key(&mut s, KeyCode::F(4));
    assert!(s.entry.is_none());
    result["profiles"]["studio"]["accounts"][0]["exhausted"] = json!(false);
    s.update(&result);
    key(&mut s, KeyCode::F(4));
    s.event(&Event::Paste("choice".into()), 80, 24);
    expect_request(
        key(&mut s, KeyCode::Enter),
        json!({"op":"connect","provider":"studio","model":"choice"}),
    );
}

#[test]
fn initial_key_and_filtered_addition_return_to_an_unfiltered_provider_menu() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    s.update(&json!({"profiles":{}, "keys":[], "saved":[]}));
    choose(&mut s, "Google Gemini API");
    s.event(&Event::Paste("initial".into()), 80, 24);
    expect_request(
        key(&mut s, KeyCode::Enter),
        json!({"op":"save_key","provider":"google","key":"initial"}),
    );
    let mut result = status("google");
    result["profiles"]["google"]["accounts"]
        .as_array_mut()
        .unwrap()
        .pop();
    s.update(&result);
    assert!(s
        .rows()
        .iter()
        .any(|r| r.label == "Personal #1" && r.value == "Active"));
    for c in "add".chars() {
        key(&mut s, KeyCode::Char(c));
    }
    key(&mut s, KeyCode::Enter);
    key(&mut s, KeyCode::Esc);
    assert_eq!(s.query, "add");
    key(&mut s, KeyCode::Enter);
    s.event(&Event::Paste("second".into()), 80, 24);
    expect_request(
        key(&mut s, KeyCode::Enter),
        json!({"op":"save_key","provider":"google","key":"second"}),
    );
    let mut result = status("google");
    result["profiles"]["google"]["accounts"][0]["active"] = json!(false);
    result["profiles"]["google"]["accounts"][1]["active"] = json!(true);
    s.update(&result);
    assert!(s
        .rows()
        .iter()
        .any(|r| r.label == "Work #2" && r.value == "Active"));
    expect_request(
        choose(&mut s, "Models"),
        json!({"op":"connect","provider":"google"}),
    );
}

#[test]
fn compatible_and_older_daemon_paths_keep_their_existing_requests() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    s.update(&json!({"profiles":{}}));
    focus(&mut s, "Compatible API");
    key(&mut s, KeyCode::F(3));
    assert!(s.entry.is_none());
    key(&mut s, KeyCode::F(4));
    s.event(&Event::Paste("local".into()), 80, 24);
    expect_request(
        key(&mut s, KeyCode::Enter),
        json!({"op":"connect","provider":"compatible","model":"local"}),
    );
    let mut old = Settings::new(Prefs::default(), "Default".into(), 120, true);
    open(
        &mut old,
        &json!({"connected":true,"saved":["google"],"account":"Personal"}),
        "ChatGPT plan",
    );
    expect_request(
        choose(&mut old, "Sign out"),
        json!({"op":"connect","provider":"logout"}),
    );
    key(&mut old, KeyCode::Esc);
    focus(&mut old, "Google Gemini API");
    expect_request(
        key(&mut old, KeyCode::Delete),
        json!({"op":"forget_key","provider":"google"}),
    );
}

#[test]
fn filtering_with_spaces_cannot_enable_automatic_switching() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    open(&mut s, &status("chatgpt"), "ChatGPT plan");
    for c in "auto-switch accounts".chars() {
        assert!(matches!(key(&mut s, KeyCode::Char(c)), Action::None));
    }
    assert_eq!(s.query, "auto-switch accounts");
    let compact = screen(&s, 32, 12, GlyphTier::Ascii);
    assert!(compact.contains("Auto-switch") && compact.contains("Off"));
    let full = screen(&s, 92, 26, GlyphTier::UnicodeSafe);
    assert!(
        full.contains("ChatGPT usage limit before a reply")
            && full.contains("Same provider and model")
    );
    assert!(!full.contains("opaque-"));
    expect_request(
        key(&mut s, KeyCode::Enter),
        json!({"op":"auto_switch","provider":"chatgpt","enabled":true}),
    );
}

#[test]
fn hidden_key_entry_cannot_submit_or_collect_more_text_until_resized() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    s.update(&json!({"profiles":{}}));
    choose(&mut s, "Anthropic API");
    s.event(&Event::Paste("synthetic-value".into()), 80, 24);
    for (w, h) in [(12, 24), (80, 8)] {
        s.event(&Event::Paste("hidden".into()), w, h);
        assert!(matches!(
            s.event(&Event::Key(KeyCode::Enter.into()), w, h),
            Action::None
        ));
        assert!(!screen(&s, w as usize, h as usize, GlyphTier::Ascii).contains("synthetic-value"));
    }
    expect_request(
        key(&mut s, KeyCode::Enter),
        json!({"op":"save_key","provider":"anthropic","key":"synthetic-value"}),
    );
}

fn custom_status() -> Value {
    let mut info = status("custom-lab");
    info["custom_providers"] = json!(true);
    info["presets"] = json!([{"id":"custom-lab","label":"Mon labo","origin":"https://unit.invalid/v1",
        "source":"standard","custom":true,"manual":[],"revision":"one"}]);
    info
}

#[test]
fn custom_provider_terminal_preview_is_private_and_never_starts_a_chat() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    s.update(&json!({"profiles":{},"custom_providers":true}));
    choose(&mut s, "Add custom provider");
    for (field, input) in [
        ("Provider name", "Mon labo"),
        ("API base URL", "https://unit.invalid/v1"),
        ("API key (optional)", "private-fixture-key"),
        ("Manual model IDs", "a, b"),
    ] {
        assert!(matches!(choose(&mut s, field), Action::None));
        s.event(&Event::Paste(input.into()), 80, 24);
        assert!(matches!(key(&mut s, KeyCode::Enter), Action::None));
    }
    assert!(!format!("{s:?}").contains("private-fixture-key"));
    assert!(!s
        .rows()
        .iter()
        .any(|r| r.hint.contains("private-fixture-key")));
    expect_request(
        choose(&mut s, "Preview models"),
        json!({"op":"preview_provider","label":"Mon labo",
        "base_url":"https://unit.invalid/v1","source":"standard","manual":["a","b"],"key":"private-fixture-key"}),
    );
    s.update(&json!({"preview_id":"test","preview_models":[{"id":"a","vision":true,"context_length":30000,"video":false}]}));
    assert_eq!(s.page_title(), "Review models");
    assert!(matches!(key(&mut s, KeyCode::Enter), Action::None));
    assert_eq!(s.page_title(), "Model details");
    let row = |key: &str| s.rows().into_iter().find(|r| r.label == key).unwrap().value;
    assert_eq!(row("Images"), "Yes");
    assert_eq!(row("Video"), "No");
    assert_eq!(row("Audio"), "Unknown");
    assert_eq!(row("Context window"), "30000");
    choose(&mut s, "Show in model picker");
    assert_eq!(
        s.rows()
            .iter()
            .find(|r| r.label == "Show in model picker")
            .unwrap()
            .toggle,
        Some(false)
    );
    choose(&mut s, "Show in model picker");
    key(&mut s, KeyCode::Esc);
    expect_request(
        choose(&mut s, "Save provider"),
        json!({"op":"save_provider","preview_id":"test","key":"private-fixture-key","replace":false}),
    );
    let mut result = custom_status();
    result["saved_provider"] = json!("custom-lab");
    s.update(&result);
    assert_eq!(s.page_title(), "Mon labo");
    expect_request(
        choose(&mut s, "Auto-switch accounts"),
        json!({"op":"auto_switch","provider":"custom-lab","enabled":true}),
    );
    s.update(&result);
    choose(&mut s, "Edit provider");
    expect_request(
        choose(&mut s, "Preview models"),
        json!({"op":"preview_provider","provider":"custom-lab","revision":"one",
        "label":"Mon labo","base_url":"https://unit.invalid/v1","source":"standard","manual":[]}),
    );
    key(&mut s, KeyCode::Esc);
    choose(&mut s, "Remove provider");
    assert_eq!(s.index, 0);
    expect_request(
        choose(&mut s, "Remove provider and keys"),
        json!({"op":"remove_provider","provider":"custom-lab","revision":"one"}),
    );
}

#[test]
fn custom_provider_terminal_refresh_is_scoped_and_details_preserve_the_search() {
    use std::time::{Duration, Instant};
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    let mut info = custom_status();
    open(&mut s, &info, "Mon labo");
    assert!(s
        .catalog_refresh_due(Instant::now() + Duration::from_secs(90))
        .is_none());
    expect_request(
        choose(&mut s, "Models"),
        json!({"op":"connect","provider":"custom-lab"}),
    );
    info["models"] =
        json!([{"id":"first","label":"Camera","vision":true},{"id":"embed","chat":false}]);
    s.update(&info);
    assert!(s
        .catalog_refresh_due(Instant::now() + Duration::from_secs(50))
        .is_none());
    let expected = json!({"op":"connect","provider":"custom-lab","refresh":true});
    assert_eq!(
        s.catalog_refresh_due(Instant::now() + Duration::from_secs(62)),
        Some(expected.clone())
    );
    s.update(&info);
    for c in "images".chars() {
        key(&mut s, KeyCode::Char(c));
    }
    assert_eq!(s.rows().len(), 1);
    key(&mut s, KeyCode::F(6));
    assert_eq!(s.page_title(), "Model details");
    assert!(s
        .catalog_refresh_due(Instant::now() + Duration::from_secs(70))
        .is_none());
    key(&mut s, KeyCode::Esc);
    assert_eq!(s.query, "images");
    expect_request(
        key(&mut s, KeyCode::F(5)),
        json!({"op":"connect","provider":"custom-lab","refresh":true,"manual_reload":true}),
    );
    info["models"][1] = json!({"id":"next","vision":true});
    s.update(&info);
    assert_eq!(s.query, "images");
    assert_eq!(s.rows().len(), 2);
    expect_request(
        choose(&mut s, "next"),
        json!({"op":"start","provider":"custom-lab","model":"next"}),
    );
    key(&mut s, KeyCode::Esc);
    key(&mut s, KeyCode::Esc);
    assert_eq!(s.page_title(), "Mon labo");
}

#[test]
fn custom_provider_terminal_import_copies_only_the_explicit_address() {
    let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
    let info = json!({"custom_providers":true,"profiles":{},"can_import":true});
    open(&mut s, &info, "Compatible API");
    expect_request(
        choose(&mut s, "Set up saved accounts"),
        json!({"op":"compatible_template"}),
    );
    s.update(&json!({"base_url":"http://127.0.0.1:1234/v1"}));
    expect_request(
        choose(&mut s, "Preview models"),
        json!({"op":"preview_provider","label":"My server",
        "base_url":"http://127.0.0.1:1234/v1","source":"standard","manual":[]}),
    );
}

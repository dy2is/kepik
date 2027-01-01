use super::*;
use crate::{tr, Panel};
use egui::{vec2, Context, Event, FullOutput, Key, PointerButton, Pos2, RawInput, Rect, Shape};

const A: &str = "00000000-0000-4000-8000-000000000001";
const B: &str = "00000000-0000-4000-8000-000000000002";

fn account(id: &str, active: bool, connected: bool, exhausted: bool) -> Value {
    let label = if id == A { "#1" } else { "#2" };
    json!({"id":id,"label":label,"active":active,"connected":connected,"exhausted":exhausted})
}

fn status(provider: &str, rows: Vec<Value>, auto_switch: bool) -> Value {
    let mut info = json!({"profiles":{}, "presets":[
        {"id":"go","label":"OpenCode Go","origin":"fixture","plan":true}
    ]});
    info["profiles"][provider] = json!({"accounts":rows,"auto_switch":auto_switch});
    info
}

// Real modal layout, pointer events and bridge queue. No browser, vault,
// websocket, installation, or provider credentials are involved.
struct Dialog {
    app: crate::Desktop,
    queue: mpsc::Receiver<Request>,
    ctx: Context,
    screen: Rect,
}

impl Dialog {
    fn new(info: &Value, narrow: bool) -> Self {
        let (mut app, queue) = super::submissions::attached();
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        app.theme.motion = false;
        app.theme.apply(&ctx);
        let size = if narrow {
            vec2(460., 530.)
        } else {
            vec2(900., 850.)
        };
        let mut d = Self {
            app,
            queue,
            ctx,
            screen: Rect::from_min_size(Pos2::ZERO, size),
        };
        d.app.panel = Some(Panel::Models);
        d.app.open_accounts();
        d.reply(json!({"op":"status"}), info);
        d
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = RawInput {
            screen_rect: Some(self.screen),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| self.app.modal(ctx))
    }

    fn visible(&mut self) -> Vec<(String, Rect)> {
        self.frame(vec![]);
        self.frame(vec![])
            .shapes
            .iter()
            .filter_map(|s| {
                let Shape::Text(t) = &s.shape else {
                    return None;
                };
                let rect = Rect::from_min_size(t.pos, t.galley.size());
                s.clip_rect
                    .expand(1.)
                    .contains_rect(rect)
                    .then(|| (t.galley.job.text.clone(), rect))
            })
            .collect()
    }

    fn contains(&mut self, text: &str) -> bool {
        self.visible().iter().any(|(s, _)| s == text)
    }

    fn click(&mut self, text: &str) {
        let visible = self.visible();
        let mut matches = visible.iter().filter(|(s, _)| s == text);
        let (_, target) = matches
            .next()
            .unwrap_or_else(|| panic!("missing or clipped {text:?}: {visible:?}"));
        assert!(matches.next().is_none(), "duplicated {text:?}");
        let pos = target.center();
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
    }

    fn scroll(&mut self, points: f32) {
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., points),
            modifiers: Default::default(),
        };
        self.frame(vec![Event::PointerMoved(self.screen.center()), wheel]);
        for _ in 0..200 {
            self.frame(vec![]);
        }
    }

    fn escape(&mut self) {
        for pressed in [true, false] {
            self.frame(vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            }]);
        }
    }

    fn request(&mut self, expected: Value) -> u64 {
        let req = self.queue.try_recv().expect("settings request");
        assert_eq!(req.method, "settings");
        assert_eq!(req.params, expected);
        self.idle();
        req.id
    }

    fn reply(&mut self, expected: Value, result: &Value) {
        let id = self.request(expected);
        self.app.response(id, "settings", Ok(result.clone()));
    }

    fn idle(&mut self) {
        assert!(self.queue.try_recv().is_err(), "unexpected extra request");
    }

    fn provider(&mut self, label: &str, info: &Value) {
        self.click(label);
        self.reply(json!({"op":"status"}), info);
    }
}

#[test]
fn connected_chatgpt_groups_usage_add_and_models_and_esc_keeps_the_draft() {
    let mut info = status("chatgpt", vec![account(A, true, true, false)], false);
    info["connected"] = json!(true);
    info["registration"] = json!(true);
    let mut d = Dialog::new(&info, true);
    assert!(!d.contains(tr("Manage ChatGPT usage")));
    d.provider(tr("ChatGPT plan"), &info);
    assert!(d.contains(tr("Choose a model")));
    assert!(d.contains(tr("Sign out")));
    d.click(tr("Manage ChatGPT usage"));
    d.reply(json!({"op":"connect","provider":"usage"}), &info);
    d.click(tr("Add account"));
    d.reply(json!({"op":"add_account","provider":"chatgpt"}), &info);
    d.click(tr("Choose a model"));
    let connect = json!({"op":"connect","provider":"chatgpt"});
    let catalog = json!({"models":[{"id":"fixture-model"}]});
    d.reply(connect.clone(), &catalog);
    assert!(d.contains("fixture-model"));
    d.click(crate::design::icons::ARROW_LEFT);
    d.click(tr("Choose a model"));
    let abandoned = d.request(connect);
    d.escape();
    d.reply(
        json!({"op":"cancel_pending","request_id":abandoned}),
        &json!({}),
    );
    d.app.response(abandoned, "settings", Ok(catalog));
    assert!(d.app.accounts.models.is_empty());
    assert!(d.contains(tr("Manage ChatGPT usage")));
    d.escape();
    assert!(d.contains(tr("Search providers")));
    d.escape();
    assert!(d.app.panel == Some(Panel::Models));
    assert_eq!(d.app.draft, "note via composer");
    d.idle();
}

#[test]
fn leaving_browser_login_unblocks_immediate_retry_and_ignores_late_results() {
    let info = status("chatgpt", vec![account(A, true, true, false)], false);
    let mut d = Dialog::new(&info, false);
    d.provider(tr("ChatGPT plan"), &info);
    d.click(tr("Add account"));
    let id = d.request(json!({"op":"add_account","provider":"chatgpt"}));
    d.escape();
    let cancellation = d.request(json!({"op":"cancel_pending","request_id":id}));
    assert!(d.app.accounts.request.is_none());
    d.click(tr("ChatGPT plan"));
    let next = d.request(json!({"op":"status"}));
    d.app.response(id, "settings", Err("stale login".into()));
    d.app.response(cancellation, "settings", Ok(json!({})));
    assert_eq!(d.app.accounts.request.as_ref().unwrap().0, next);
    assert!(d.app.accounts.message.is_empty());
    d.app.response(next, "settings", Ok(info));
    assert!(d.contains(tr("Add account")));
}

#[test]
fn back_from_loading_default_catalog_ignores_late_reply() {
    let mut d = Dialog::new(
        &json!({"default_available":true,"default_model":"demo"}),
        false,
    );
    d.app.start_picker();
    let request = d.queue.try_recv().unwrap();
    assert_eq!(request.method, "models");
    d.visible();
    d.escape();
    d.reply(
        json!({"op":"cancel_pending","request_id":request.id}),
        &json!({}),
    );
    d.app
        .response(request.id, "models", Ok(json!({"models":[{"id":"stale"}]})));
    assert!(d.app.picker.pending.is_none());
    assert!(d.app.picker.source.is_none());
    assert!(d.app.accounts.models.is_empty());
}

#[test]
fn chatgpt_confirms_individual_sign_out_then_reconnect_or_remove() {
    let connected = status("chatgpt", vec![account(A, true, true, false)], false);
    let signed_out = status("chatgpt", vec![account(A, false, false, false)], false);
    let mut d = Dialog::new(&connected, false);
    d.provider(tr("ChatGPT plan"), &connected);
    assert!(!d.contains(tr("Remove")));
    d.click(tr("Sign out"));
    d.idle();
    d.click(tr("Cancel"));
    d.idle();
    for reconnect in [true, false] {
        d.click(tr("Sign out"));
        d.idle();
        d.click(tr("Sign out"));
        d.reply(
            json!({"op":"sign_out","provider":"chatgpt","account_id":A}),
            &signed_out,
        );
        assert!(d.contains(tr("Disconnected")));
        assert!(!d.contains(tr("Choose a model")));
        if reconnect {
            d.click(tr("Reconnect"));
            d.reply(
                json!({"op":"add_account","provider":"chatgpt","account_id":A}),
                &connected,
            );
        } else {
            d.click(tr("Remove"));
            d.idle();
            d.escape();
            d.idle();
            d.click(tr("Remove"));
            d.click(tr("Remove"));
            d.reply(
                json!({"op":"remove_account","provider":"chatgpt","account_id":A}),
                &status("chatgpt", vec![], false),
            );
            assert!(!d.contains(tr("Reconnect")));
            assert!(d.contains(tr("Add account")));
        }
    }
}

#[test]
fn provider_switch_is_explicit_scoped_and_resets_paused_accounts_by_id() {
    for (provider, label) in [
        ("chatgpt", tr("ChatGPT plan")),
        ("openrouter", "OpenRouter"),
        ("openai", tr("OpenAI API")),
        ("go", "OpenCode Go"),
    ] {
        let rows = vec![account(A, true, true, false), account(B, false, true, true)];
        let off = status(provider, rows.clone(), false);
        let on = status(provider, rows, true);
        let mut d = Dialog::new(&off, false);
        d.provider(label, &off);
        d.idle();
        let toggle = tr("Switch accounts automatically");
        d.click(toggle);
        d.reply(
            json!({"op":"auto_switch","provider":provider,"enabled":true}),
            &on,
        );
        d.click(toggle);
        d.reply(
            json!({"op":"auto_switch","provider":provider,"enabled":false}),
            &off,
        );
        d.click(tr("Use again"));
        let switched = status(
            provider,
            vec![
                account(A, false, true, false),
                account(B, true, true, false),
            ],
            false,
        );
        d.reply(
            json!({"op":"select_account","provider":provider,"account_id":B}),
            &switched,
        );
        d.click(tr("Set active"));
        d.reply(
            json!({"op":"select_account","provider":provider,"account_id":A}),
            &off,
        );
        d.escape();
        // The daemon may have selected another account while the list was open.
        d.provider(label, &switched);
        assert!(!d.contains(tr("Use again")));
        d.click(tr("Set active"));
        d.reply(
            json!({"op":"select_account","provider":provider,"account_id":A}),
            &off,
        );
    }
}

#[test]
fn inactive_profiles_do_not_launch_auth_or_enable_switching() {
    for rows in [
        vec![
            account(A, true, true, false),
            account(B, false, false, false),
        ],
        vec![
            account(A, false, true, false),
            account(B, false, true, false),
        ],
    ] {
        let mut info = status("chatgpt", rows, false);
        info["connected"] = json!(true);
        let mut d = Dialog::new(&info, false);
        d.provider(tr("ChatGPT plan"), &info);
        d.click(tr("Switch accounts automatically"));
        d.idle();
        let active = info["profiles"]["chatgpt"]["accounts"][0]["active"] == true;
        assert_eq!(d.contains(tr("Choose a model")), active);
        assert_eq!(crate::panels::can_choose_models(&info, "chatgpt"), active);
    }
}

#[test]
fn openrouter_add_and_removal_are_browser_and_account_specific() {
    let empty = status("openrouter", vec![], false);
    let mut d = Dialog::new(&empty, false);
    d.provider("OpenRouter", &empty);
    d.click(tr("Add account"));
    let added = status("openrouter", vec![account(A, true, true, false)], false);
    d.reply(json!({"op":"add_account","provider":"openrouter"}), &added);
    d.click(tr("Remove"));
    assert!(d.contains(tr("Forget local access. Revoke the key in OpenRouter.")));
    d.idle();
    d.click(tr("Remove"));
    d.reply(
        json!({"op":"remove_account","provider":"openrouter","account_id":A}),
        &empty,
    );
    assert!(!d.contains(tr("Choose a model")));
}

#[test]
fn adding_a_key_masks_input_and_errors_and_preserves_manual_model_selection() {
    let info = status("go", vec![account(A, true, true, false)], false);
    let mut d = Dialog::new(&info, false);
    d.provider("OpenCode Go", &info);
    d.click(tr("Add key"));
    d.click(tr("Plan key"));
    let key = "synthetic-credential-for-rendering-test";
    d.frame(vec![Event::Text(key.into())]);
    assert!(!d.visible().iter().any(|(text, _)| text.contains(key)));
    d.click(tr("Save key"));
    let id = d.request(json!({"op":"save_key","provider":"go","key":key}));
    // Keep the masked field until the daemon confirms the save.
    assert!(matches!(&d.app.accounts.entry, Some(crate::Entry::Key(text)) if text == key));
    d.click(tr("Plan key"));
    d.frame(vec![Event::Text("ignored".into())]);
    assert!(matches!(&d.app.accounts.entry, Some(crate::Entry::Key(text)) if text == key));
    assert!(!d.visible().iter().any(|(text, _)| text.contains(key)));
    d.idle();
    d.app
        .response(id, "settings", Err(format!("provider rejected {key}")));
    assert!(d.contains(tr(
        "Could not save the key. Check the key and your local vault."
    )));
    assert!(matches!(&d.app.accounts.entry, Some(crate::Entry::Key(text)) if text == key));
    assert!(!d.visible().iter().any(|(text, _)| text.contains(key)));
    assert!(!d.app.accounts.message.contains(key));
    assert!(!d.app.error.contains(key));
    d.click(crate::design::icons::ARROW_LEFT);
    assert!(d.app.accounts.entry.is_none());
    assert!(!d.visible().iter().any(|(text, _)| text.contains(key)));
    d.click(tr("Add key"));
    d.click(tr("Plan key"));
    d.frame(vec![Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND | egui::Modifiers::CTRL,
    }]);
    assert!(matches!(&d.app.accounts.entry, Some(crate::Entry::Key(text)) if text.is_empty()));
    d.click(crate::design::icons::ARROW_LEFT);
    d.click(tr("Enter a model ID"));
    d.click(tr("Exact model ID"));
    d.frame(vec![Event::Text("org/exact-name".into())]);
    d.click(tr("Select model"));
    d.reply(
        json!({"op":"connect","provider":"go","model":"org/exact-name"}),
        &json!({"models":[{"id":"org/exact-name"}]}),
    );
    d.app.route = "OpenCode Go".into();
    assert!(d.contains(tr("The new model may need to reprocess the conversation without cached context. The first reply may take longer and cost more.")));
    d.click("org/exact-name");
    d.reply(
        json!({"op":"switch_model","provider":"go","model":"org/exact-name","session_id":"old"}),
        &json!({"accepted":true,"session_id":"old","model":"org/exact-name","connection_name":"OpenCode Go"}),
    );
    assert_eq!(d.app.session, "old");
    assert_eq!(d.app.model, "org/exact-name");
    assert_eq!(d.app.draft, "note via composer");
    assert!(d.app.opening.is_none());
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_account_picker_persists_only_the_chosen_profile() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let start = || {
        let b = Bridge::launch(
            project.path().canonicalize().unwrap(),
            egui::Context::default(),
            Ok(test_command(home.path())),
        );
        assert!(matches!(receive(&b), Notice::Ready));
        b
    };
    let b = start();
    let save = |key: &str| {
        let info = rpc(
            &b,
            "settings",
            json!({"op":"save_key","provider":"go","key":key}),
        )
        .unwrap();
        assert!(!info.to_string().contains("profile-secret"));
        info
    };
    let first = save("profile-secret-1");
    let a = first["profiles"]["go"]["accounts"][0]["id"].clone();
    assert!(a.is_string());
    let info = save("profile-secret-2");
    let rows = &info["profiles"]["go"]["accounts"];
    assert_eq!(rows[0]["id"], a);
    assert_eq!(rows[1]["active"], true);
    let second = rows[1]["id"].clone();
    assert_ne!(a, second);
    assert_eq!(info["profiles"]["go"]["auto_switch"], false);
    let enable = json!({"op":"auto_switch","provider":"go","enabled":true});
    let switched = rpc(&b, "settings", enable).unwrap();
    assert_eq!(switched["profiles"]["go"]["auto_switch"], true);
    let select = json!({"op":"select_account","provider":"go","account_id":a});
    let selected = rpc(&b, "settings", select).unwrap();
    assert_eq!(selected["profiles"]["go"]["accounts"][0]["active"], true);
    // A manually supplied fixture model exercises the real catalog and
    // session admission without contacting the provider.
    let load = json!({"op":"connect","provider":"go","model":"offline-fixture"});
    rpc(&b, "settings", load).unwrap();
    let start_request = json!({"op":"start","provider":"go","model":"offline-fixture"});
    let session = rpc(&b, "settings", start_request.clone()).unwrap();
    let sid = &session["session_id"];
    assert!(sid.is_string());
    let replay = rpc(&b, "attach", json!({"session_id":sid})).unwrap();
    let history = replay["replay"].to_string();
    assert!(!history.contains("profile-secret") && !history.contains(a.as_str().unwrap()));
    let remove = json!({"op":"remove_account","provider":"go","account_id":second});
    let removed = rpc(&b, "settings", remove.clone()).unwrap();
    assert_eq!(removed["profiles"]["go"]["auto_switch"], false);
    assert_eq!(
        removed["profiles"]["go"]["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(rpc(&b, "settings", remove).is_err());
    assert!(rpc(&b, "settings", start_request).is_err());
    drop(b);
    let b = start();
    let status = rpc(&b, "settings", json!({"op":"status"})).unwrap();
    if first["notice"]
        .as_str()
        .is_some_and(|s| s.contains("Vault unavailable"))
    {
        assert!(status["profiles"]["go"].is_null());
    } else {
        assert_eq!(status["profiles"]["go"], removed["profiles"]["go"]);
        assert_eq!(status["profiles"]["go"]["accounts"][0]["id"], a);
    }
    assert!(!status.to_string().contains("profile-secret"));
}

#[test]
#[ignore = "temporarily switches process-wide language, run serially"]
fn account_picker_in_french_has_one_chatgpt_entry_with_actions_inside() {
    let mut info = status("chatgpt", vec![account(A, true, true, false)], false);
    info["profiles"]["chatgpt"]["accounts"][0]["label"] = json!("#1 · perso@example.org");
    let mut d = Dialog::new(&info, true);
    let mut preferences = serde_json::to_value(crate::Preferences::default()).unwrap();
    preferences["language"] = json!("french");
    let fr: crate::Preferences = serde_json::from_value(preferences.clone()).unwrap();
    fr.apply(&d.ctx);
    struct Restore(Context, Value);
    impl Drop for Restore {
        fn drop(&mut self) {
            self.1["language"] = json!("english");
            let en: crate::Preferences = serde_json::from_value(self.1.clone()).unwrap();
            en.apply(&self.0);
        }
    }
    let _reset = Restore(d.ctx.clone(), preferences);
    assert_eq!(tr("ChatGPT plan"), "Abonnement ChatGPT");
    assert!(!d.contains(tr("Sign out")));
    assert!(!d.contains(tr("Manage ChatGPT usage")));
    d.provider("Abonnement ChatGPT", &info);
    assert!(d.contains(tr("Choose a model")));
    assert!(d.contains(tr("Active")));
    assert!(d.contains(tr("Sign out")));
    d.click(tr("Manage ChatGPT usage"));
    d.reply(json!({"op":"connect","provider":"usage"}), &info);
    d.click(tr("Add account"));
    d.reply(json!({"op":"add_account","provider":"chatgpt"}), &info);
    d.click(tr("Sign out"));
    d.click(tr("Cancel"));
    d.idle();
}

const SERVER_ID: &str = "custom-10000000000040008000000000000000";

fn custom_status() -> Value {
    let mut info = status(SERVER_ID, vec![account(A, true, true, false)], false);
    info["custom_providers"] = json!(true);
    info["presets"] = json!([{"id":SERVER_ID,"custom":true,"label":"Lab Gateway","origin":"https://lab.invalid/v1",
        "source":"standard","revision":"revision","anonymous":false,"manual":[]}]);
    info
}

#[test]
fn custom_provider_real_form_previews_without_saving_or_picking_and_requires_confirmation() {
    let mut d = Dialog::new(
        &json!({"custom_providers":true,"profiles":{},"presets":[]}),
        false,
    );
    d.click(tr("Add custom provider"));
    d.visible();
    d.frame(vec![Event::Text("Lab Gateway".into())]);
    d.click("https://example.com/v1");
    d.frame(vec![Event::Text("https://lab.invalid/v1".into())]);
    d.click(tr("Leave blank for a server without a key"));
    d.frame(vec![Event::Text("synthetic-screen-secret".into())]);
    assert!(!d.contains("synthetic-screen-secret"));
    d.idle();
    d.click(tr("Preview models"));
    let preview = json!({"preview_id":"receipt","origin":"https://lab.invalid/v1",
        "preview_models":[{"id":"model-id","label":"A model","context_length":190000,"vision":true,"video":false}]});
    d.reply(
        json!({"op":"preview_provider","label":"Lab Gateway","base_url":"https://lab.invalid/v1",
        "source":"standard","key":"synthetic-screen-secret","manual":[]}),
        &preview,
    );
    assert!(d.contains(tr("Review models")));
    assert!(!d
        .app
        .accounts
        .info
        .to_string()
        .contains("synthetic-screen-secret"));
    d.click("A model");
    assert!(d.contains(tr("Show in model picker")));
    assert!(d.contains(tr("Images")));
    // The facts of the service come after the choices.
    d.scroll(-9000.);
    assert!(d.contains(tr("Context window")));
    d.scroll(9000.);
    d.idle();
    d.click(tr("Save provider"));
    let mut info = custom_status();
    info["saved_provider"] = json!(SERVER_ID);
    d.reply(json!({"op":"save_provider","preview_id":"receipt","key":"synthetic-screen-secret","replace":false}),&info);
    assert!(d.contains(tr("Choose a model")));
    assert!(d.contains(tr("Edit provider")));
    assert!(d.contains(tr("Add key")));
    assert!(d.app.accounts.entry.is_none());
    assert_eq!(d.app.accounts.provider, SERVER_ID);
    assert!(!d
        .app
        .accounts
        .info
        .to_string()
        .contains("synthetic-screen-secret"));
    d.click(tr("Edit provider"));
    assert!(d.contains("https://lab.invalid/v1"));
    assert!(d.contains(tr("Uses the active key. Manage keys on the provider page.")));
    d.escape();
    d.click(tr("Remove provider"));
    d.idle();
    d.click(tr("Remove"));
    d.reply(
        json!({"op":"remove_provider","provider":SERVER_ID,"revision":"revision"}),
        &json!({"custom_providers":true,"presets":[],"profiles":{},"removed_provider":SERVER_ID}),
    );
    assert!(d.contains(tr("Add custom provider")));
    assert!(d.app.accounts.provider.is_empty());
    assert_eq!(d.app.draft, "note via composer");
    d.idle();
}

#[test]
fn custom_provider_preview_without_name_derives_label_from_host() {
    // Regression: an empty provider name used to leave the Preview
    // button disabled with no explanation — clicking it did nothing.
    // The URL alone must be enough; the label falls back to the host.
    let mut d = Dialog::new(
        &json!({"custom_providers":true,"profiles":{},"presets":[]}),
        false,
    );
    d.click(tr("Add custom provider"));
    d.visible();
    d.click("https://example.com/v1");
    d.frame(vec![Event::Text("https://lab.invalid/v1".into())]);
    d.click(tr("Leave blank for a server without a key"));
    d.frame(vec![Event::Text("synthetic-screen-secret".into())]);
    assert!(!d.contains("synthetic-screen-secret"));
    d.idle();
    d.click(tr("Preview models"));
    let preview = json!({"preview_id":"receipt","origin":"https://lab.invalid/v1",
        "preview_models":[{"id":"model-id","label":"A model"}]});
    d.reply(
        json!({"op":"preview_provider","label":"lab.invalid","base_url":"https://lab.invalid/v1",
        "source":"standard","key":"synthetic-screen-secret","manual":[]}),
        &preview,
    );
    assert!(d.contains(tr("Review models")));
    d.idle();
}

#[test]
fn custom_provider_preview_error_is_visible_after_return_to_form() {
    // Regression: the daemon error used to render inside the editor's
    // scroll area at the top, while the scroll offset stayed at the
    // bottom (where Preview was) — the failure looked like a no-op.
    let mut d = Dialog::new(
        &json!({"custom_providers":true,"profiles":{},"presets":[]}),
        false,
    );
    d.click(tr("Add custom provider"));
    d.visible();
    d.click("https://example.com/v1");
    d.frame(vec![Event::Text("https://lab.invalid/v1".into())]);
    d.click(tr("Leave blank for a server without a key"));
    d.frame(vec![Event::Text("synthetic-screen-secret".into())]);
    d.idle();
    d.click(tr("Preview models"));
    let id = d.request(
        json!({"op":"preview_provider","label":"lab.invalid","base_url":"https://lab.invalid/v1",
        "source":"standard","key":"synthetic-screen-secret","manual":[]}),
    );
    d.app.response(
        id,
        "settings",
        Err("Access denied. Check the key and server.".into()),
    );
    assert!(
        d.contains("Access denied. Check the key and server."),
        "preview error must be visible on the returned form"
    );
    assert!(d.contains(tr("Preview models")));
    d.idle();
}

#[test]
fn custom_provider_narrow_preview_and_filter_survive_refresh_and_back() {
    let info = custom_status();
    let mut d = Dialog::new(&info, true);
    d.click(tr("Add custom provider"));
    d.app.accounts.provider_preview("preview_provider",&json!({
        "origin":"https://lab.invalid/v1","preview_id":"review","preview_models":[{"id":"model-id","label":"A model","vision":true}]
    }));
    assert!(d.contains(tr("Save provider")));
    assert!(d.contains("A model"));
    d.escape();
    assert!(d.contains(tr("Provider name")));
    d.escape();
    d.idle();
    d.app.accounts.query = "Lab".into();
    d.provider("Lab Gateway", &info);
    d.click(tr("Choose a model"));
    let row = json!({"id":"model-id","label":"A model","vision":true});
    d.reply(
        json!({"op":"connect","provider":SERVER_ID}),
        &json!({"models":[row],"stale":true,"partial":true}),
    );
    let stale = tr("Refresh failed. Showing the previous catalog.");
    assert!(d.visible().iter().any(|(s, _)| s.contains(stale)));
    assert!(d.app.accounts.query.is_empty());
    d.app.accounts.query = "vision".into();
    assert!(d.contains("A model"));
    d.click(crate::design::icons::ARROW_CLOCKWISE);
    let rich = json!({"models":[row,{"id":"next","label":"Second","vision":true,"chat":false}]});
    let reload = json!({
        "op":"connect","provider":SERVER_ID,"refresh":true,"manual_reload":true,"prefer_provider":true
    });
    d.reply(reload.clone(), &rich);
    assert!(!d.visible().iter().any(|(s, _)| s.contains(stale)));
    assert_eq!(d.app.accounts.query, "vision");
    assert!(d.app.accounts.watch.added.contains("next"));
    d.app.accounts.query = "Second".into();
    d.click(&format!("{} · Second", tr("New")));
    d.idle();
    d.click(crate::design::icons::ARROW_CLOCKWISE);
    // On an outage only the daemon can confirm that the previous list
    // belongs to this provider and active account and has not expired.
    let mut previous = rich.clone();
    previous["stale"] = json!(true);
    d.reply(reload.clone(), &previous);
    assert_eq!(d.app.accounts.models.len(), 2);
    assert_eq!(d.app.accounts.query, "Second");
    assert!(d.visible().iter().any(|(s, _)| s.contains(stale)));
    d.click(crate::design::icons::ARROW_CLOCKWISE);
    let req = d.request(reload.clone());
    let changed = "Account changed. Load models again.";
    d.app.response(req, "settings", Err(changed.into()));
    assert!(d.app.accounts.models.is_empty());
    assert_eq!(d.app.accounts.query, "Second");
    assert!(d.contains(tr(changed)));
    assert!(!d.visible().iter().any(|(s, _)| s.contains(stale)));
    d.click(crate::design::icons::ARROW_CLOCKWISE);
    d.reply(reload, &rich);
    assert_eq!(d.app.accounts.query, "Second");
    assert!(d.app.accounts.watch.added.is_empty());
    assert!(d.contains("Second") && !d.contains(tr(changed)));
    d.escape();
    d.idle();
}

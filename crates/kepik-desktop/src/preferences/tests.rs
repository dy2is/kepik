use super::*;
use design::bold;

#[test]
fn access_level_defaults_and_legacy_machine_scope_migrates() {
    // Fresh prefs default to the project level with env inheritance.
    let fresh = Preferences::default();
    assert_eq!(fresh.effective_access(), AccessLevel::Project);
    assert_eq!(fresh.exec_net_full, None);
    assert_eq!(fresh.subagents_enabled, None);
    assert_eq!(fresh.context_spine_enabled, None);

    // A prefs file written by the pre-enum build (machine_scope only)
    // still resolves to Machine instead of silently downgrading.
    let legacy: Preferences = serde_json::from_str(r#"{"machine_scope":true}"#).unwrap();
    assert_eq!(legacy.effective_access(), AccessLevel::Machine);

    // Setting a level keeps the legacy mirror in sync both ways.
    let mut prefs = Preferences::default();
    prefs.set_access(AccessLevel::ReadOnly);
    assert!(!prefs.machine_scope);
    assert_eq!(prefs.effective_access(), AccessLevel::ReadOnly);
    prefs.set_access(AccessLevel::Machine);
    assert!(prefs.machine_scope);
    assert_eq!(prefs.effective_access(), AccessLevel::Machine);
    prefs.set_access(AccessLevel::Project);
    assert!(!prefs.machine_scope);

    // Snake-case serde names are the on-disk contract.
    let encoded = serde_json::to_string(&AccessLevel::ReadOnly).unwrap();
    assert_eq!(encoded, "\"read_only\"");
    assert_eq!(
        serde_json::from_str::<AccessLevel>("\"machine\"").unwrap(),
        AccessLevel::Machine
    );
}

#[test]
fn machine_commands_require_a_fresh_opt_in_after_a_downgrade() {
    let mut prefs: Preferences = serde_json::from_str(
        r#"{"access_level":"project","machine_scope":true,"exec_root_machine":true}"#,
    )
    .unwrap();
    assert_eq!(prefs.effective_access(), AccessLevel::Project);
    assert!(!prefs.machine_commands());
    prefs.set_access(AccessLevel::Machine);
    assert_eq!(prefs.exec_root_machine, None);
    prefs.exec_root_machine = Some(true);
    let restored: Preferences =
        serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
    assert_eq!(restored.machine_commands(), cfg!(windows));
    for level in [AccessLevel::Project, AccessLevel::ReadOnly] {
        let mut narrowed = restored;
        narrowed.set_access(level);
        narrowed.set_access(AccessLevel::Machine);
        assert_eq!(narrowed.exec_root_machine, None);
    }
}

#[test]
fn access_panel_preserves_inherited_values_until_a_real_click() {
    use egui::accesskit::{Action, ActionRequest, Toggled};
    let (bridge, _peer) = bridge::fixture::pair();
    let ctx = Context::default();
    ctx.enable_accesskit();
    design::fonts(&ctx);
    let mut app = Desktop::with_bridge(
        &ctx,
        PathBuf::from("chosen"),
        bridge,
        Preferences::default(),
    );
    app.online = true;
    app.advanced_access_open = true;
    app.capabilities_report = Some(json!({
        "effects_posture":"project", "subagents_enabled":false, "context_spine":false,
        "review_enabled":true,
        "sandbox":{"available":true, "network":"full","command_root":"project","kind":"windows_mxc"}
    }));
    let before = app.prefs;
    let mut click = None;
    for frame in 0..6 {
        let mut input = RawInput::default();
        if let Some(target) = click.take() {
            input
                .events
                .push(Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                }));
        }
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| app.access_preferences(ui));
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        let (review_id, reviewer) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(tr("Critical diff reviewer (large changes)")))
            .unwrap();
        if frame < 4 {
            assert_eq!(reviewer.toggled(), Some(Toggled::True));
            assert_eq!(app.prefs.review_enabled, None);
            if frame == 3 {
                click = Some(*review_id);
            }
        } else {
            assert_eq!(reviewer.toggled(), Some(Toggled::False));
            assert_eq!(app.prefs.review_enabled, Some(false));
        }
        let (id, network) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(tr("Allow network access in Auto mode")))
            .unwrap();
        if frame <= 1 {
            assert_eq!(network.toggled(), Some(Toggled::True));
            assert_eq!(before, app.prefs);
            assert!(!before.launch_differs(&app.prefs));
            if frame == 1 {
                click = Some(*id);
            }
        } else {
            assert_eq!(network.toggled(), Some(Toggled::False));
            assert_eq!(app.prefs.exec_net_full, Some(false));
            assert_eq!(app.prefs.subagents_enabled, None);
            assert_eq!(app.prefs.context_spine_enabled, None);
            assert_eq!(app.prefs.exec_root_machine, None);
            assert!(before.launch_differs(&app.prefs));
        }
    }
}

#[test]
fn review_preference_round_trips_and_requires_a_new_launch() {
    let inherited: Preferences = serde_json::from_str(r#"{"compact":true}"#).unwrap();
    assert_eq!(inherited.review_enabled, None);
    for enabled in [true, false] {
        let explicit = Preferences {
            review_enabled: Some(enabled),
            ..inherited
        };
        let restored: Preferences =
            serde_json::from_value(serde_json::to_value(explicit).unwrap()).unwrap();
        assert_eq!(restored, explicit);
        assert!(inherited.launch_differs(&restored));
        assert_eq!(
            bridge::LaunchPrefs::from_prefs(&restored).review_enabled,
            Some(enabled)
        );
    }
}

#[test]
fn system_motion_and_local_preference_are_independent() {
    for reduced in [false, true] {
        let prefs = Preferences {
            reduce_motion: reduced,
            ..Default::default()
        };
        for system in [None, Some(true), Some(false), Some(true)] {
            let theme = prefs.resolved_theme(Color32::BLUE, false, system);
            assert_eq!(theme.motion, !reduced && system != Some(false));
            assert_eq!(prefs.reduce_motion, reduced);
        }
    }
}

#[test]
fn assistive_click_selects_the_announced_radio_and_updates_the_switch() {
    use egui::accesskit::{Action, ActionRequest, Role, Toggled};
    let ctx = Context::default();
    ctx.enable_accesskit();
    design::fonts(&ctx);
    let t = Theme::new(Color32::BLUE, false, false);
    t.apply(&ctx);
    let mut choice = 0;
    let mut on = false;
    let mut action = None;
    for frame in 0..3 {
        let mut input = RawInput::default();
        if let Some(target) = action {
            input
                .events
                .push(Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                }));
        }
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                segments(
                    ui,
                    t,
                    &mut choice,
                    [(0, "Système"), (1, "Clair"), (2, "Sombre")],
                );
                toggle(ui, t, &mut on, "Réduire les animations");
            });
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        for (name, role, selected) in [
            ("Système", Role::RadioButton, frame == 0),
            ("Clair", Role::RadioButton, false),
            ("Sombre", Role::RadioButton, frame > 0),
            ("Réduire les animations", Role::CheckBox, frame == 2),
        ] {
            let (id, node) = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(name))
                .unwrap();
            assert_eq!(node.role(), role);
            assert_eq!(
                node.toggled(),
                Some(if selected {
                    Toggled::True
                } else {
                    Toggled::False
                })
            );
            assert!(node.supports_action(Action::Focus));
            assert!(node.supports_action(Action::Click));
            if (frame == 0 && name == "Sombre") || (frame == 1 && role == Role::CheckBox) {
                action = Some(*id);
            }
        }
    }
    assert_eq!(choice, 2);
    assert!(on);
}

#[test]
fn arrow_keys_select_and_focus_the_wrapped_choice_without_moving_the_list() {
    let ctx = Context::default();
    let mut selected = None;
    for (frame, key) in [
        None,
        None,
        Some(Key::ArrowDown),
        None,
        Some(Key::ArrowRight),
    ]
    .into_iter()
    .enumerate()
    {
        let mut input = RawInput::default();
        if let Some(key) = key {
            input.events.push(Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
        let _ = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let cells = [(); 4].map(|_| ui.allocate_exact_size(vec2(92., 40.), Sense::click()));
                if frame == 0 {
                    cells[0].1.request_focus();
                }
                if let Some(i) = controls::choice(ui, &cells, 2) {
                    selected = Some(i);
                    assert!(cells[i].1.has_focus());
                }
            });
        });
        if frame == 2 {
            assert_eq!(selected, Some(2));
        }
    }
    assert_eq!(selected, Some(3));
}

#[test]
fn search_clear_stays_in_bounds_and_returns_typing_to_the_field() {
    let ctx = Context::default();
    let t = Theme::new(Color32::BLUE, false, false);
    t.apply(&ctx);
    design::fonts(&ctx);
    let mut query = "Kepik".to_owned();
    let mut clear = Pos2::ZERO;
    for frame in 0..3 {
        let mut input = RawInput::default();
        if frame == 1 {
            input.events.push(Event::PointerMoved(clear));
            for pressed in [true, false] {
                input.events.push(Event::PointerButton {
                    pos: clear,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
        } else if frame == 2 {
            input.events.push(Event::Text("Après".into()));
        }
        let output = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let size = ui
                    .scope(|ui| {
                        ui.set_width(344.);
                        search(ui, t, &mut query, "Rechercher un modèle");
                    })
                    .response
                    .rect
                    .size();
                assert!(size.x <= 344.5, "{size:?}");
                assert!((size.y - 56.).abs() <= 0.5, "{size:?}");
            });
        });
        if frame == 0 {
            clear = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(txt) if txt.galley.job.text == ic::X => {
                        Some(txt.pos + txt.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .expect("visible clear button");
        } else if frame == 1 {
            assert!(query.is_empty());
        }
    }
    assert_eq!(query, "Après");
}

#[test]
fn color_preferences_follow_only_the_selected_system_values() {
    let mut prefs: Preferences = serde_json::from_str(r#"{"typeface":"dm_sans"}"#).unwrap();
    assert_eq!(prefs.typeface, Typeface::DmSans);
    let default = prefs.theme(Color32::BLUE, false);
    assert_eq!(default.tint, Color32::BLUE);
    assert_eq!(
        default.primary,
        Theme::new(Color32::BLUE, false, true).primary
    );
    assert_eq!(prefs.theme(Color32::RED, true).tint, Color32::RED);
    prefs.accent = Accent::Lagoon;
    prefs.dark = Some(false);
    let fixed = prefs.theme(Color32::BLUE, true);
    assert!(!fixed.dark);
    assert_ne!(default.primary, fixed.primary);
    assert_eq!(fixed.primary, prefs.theme(Color32::RED, false).primary);
    prefs.color_style = ColorStyle::Vibrant;
    let vivid = prefs.theme(Color32::RED, false);
    assert_ne!(fixed.accent, vivid.accent);
    prefs.contrast = Contrast::High;
    assert_ne!(vivid.muted, prefs.theme(Color32::RED, false).muted);
}

#[test]
fn all_font_choices_and_color_sources_remain_reachable_in_a_narrow_dialog() {
    let ctx = Context::default();
    let t = Theme::new(Color32::BLACK, true, false);
    t.apply(&ctx);
    Typeface::GoogleSans.install(&ctx);
    let mut face = Typeface::GoogleSans;
    let mut accent = Accent::System;
    let faces = [
        (Typeface::GoogleSans, "Google Sans"),
        (Typeface::DmSans, "DM Sans"),
        (Typeface::System, Typeface::System.name()),
        (Typeface::Serif, Typeface::Serif.name()),
    ];
    let mut click = None;
    for (i, choice) in Accent::ALL.into_iter().enumerate() {
        let mut input = RawInput::default();
        if let Some(pos) = click {
            input.events.push(Event::PointerMoved(pos));
            for pressed in [true, false] {
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
        }
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(262.);
                accent_picker(ui, t, Color32::BLACK, &mut accent, "Accent color");
                segments(ui, t, &mut face, faces);
            });
        });
        for (_, name) in faces {
            assert!(
                out.shapes.iter().any(|entry| matches!(&entry.shape,
                Shape::Text(text) if text.galley.job.text == name)),
                "{name}"
            );
        }
        assert_eq!(accent, choice);
        if let Some(next) = Accent::ALL.get(i + 1) {
            click = out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == next.seed(Color32::BLACK) => Some(r.rect.center()),
                _ => None,
            });
            assert!(click.is_some());
        }
    }
}

#[test]
fn narrow_french_choices_keep_labels_check_and_hit_targets() {
    let ctx = Context::default();
    let t = Theme::new(Color32::from_rgb(112, 76, 185), false, false);
    t.apply(&ctx);
    Typeface::DmSans.install(&ctx);
    let choices = [(0, "Tous"), (1, "Forfaits"), (2, "Connectés")];
    let mut previous = None;
    for mut selected in 0..3 {
        let out = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(262.);
                segments(ui, t, &mut selected, choices);
            });
        });
        let mut targets = Vec::new();
        let mut labels = Vec::new();
        for s in &out.shapes {
            match &s.shape {
                Shape::Rect(r) if r.fill == t.high || r.fill == t.primary => {
                    if r.fill == t.primary {
                        assert_eq!(targets.len(), selected);
                        assert_eq!(r.corner_radius, CornerRadius::same(24));
                    }
                    assert_eq!(r.rect.height(), 48.);
                    targets.push(r.rect);
                }
                Shape::Text(text) => labels.push(text.galley.job.text.as_str()),
                _ => {}
            }
        }
        assert_eq!(targets.len(), 3);
        assert_eq!(labels.iter().filter(|&&s| s == ic::CHECK).count(), 1);
        for (_, label) in choices {
            assert!(labels.contains(&label), "{labels:?}");
        }
        if let Some(first) = previous.as_ref() {
            assert_eq!(&targets, first);
        }
        previous = Some(targets);
    }
}

#[test]
fn existing_preferences_preserve_the_old_controls() {
    let prefs: Preferences =
        serde_json::from_str(r#"{"dark":false,"reduce_motion":true,"compact":true}"#).unwrap();
    assert_eq!(
        prefs,
        Preferences {
            dark: Some(false),
            reduce_motion: true,
            compact: true,
            ..Preferences::default()
        }
    );
    assert_eq!(prefs.language, Language::Auto);
    assert_eq!(prefs.typeface, Typeface::GoogleSans);
    assert_eq!(prefs.accent, Accent::System);
    assert_eq!(prefs.color_style, ColorStyle::Expressive);
    assert_eq!(prefs.contrast, Contrast::Standard);
    assert_eq!(prefs.zoom, 100);
    assert!(!prefs.ctrl_enter);
}

#[test]
fn changes_survive_restart_and_reset_replaces_the_whole_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("kepik/desktop.json");
    let prefs = Preferences {
        dark: Some(true),
        reduce_motion: true,
        compact: true,
        ctrl_enter: true,
        language: Language::French,
        typeface: Typeface::System,
        accent: Accent::Lagoon,
        color_style: ColorStyle::Vibrant,
        contrast: Contrast::High,
        zoom: 115,
        ..Preferences::default()
    };
    for expected in [prefs, Preferences::default()] {
        expected.write(&path).unwrap();
        let data = std::fs::read(&path).unwrap();
        assert_eq!(
            serde_json::from_slice::<Preferences>(&data).unwrap(),
            expected
        );
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }
}

#[test]
fn failed_replacement_preserves_destination_and_cleans_up() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("desktop.json");
    std::fs::create_dir(&path).unwrap();
    assert!(Preferences::default().write(&path).is_err());
    assert!(path.is_dir());
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn zoom_cannot_shrink_or_enlarge_past_the_supported_range() {
    let mut prefs = Preferences::default();
    prefs.zoom_by(-100);
    assert_eq!(prefs.zoom, MIN_ZOOM);
    prefs.zoom_by(100);
    assert_eq!(prefs.zoom, MAX_ZOOM);
    prefs.zoom_by(-5);
    assert_eq!(prefs.zoom, MAX_ZOOM - 5);
}

#[test]
fn font_changes_keep_accents_icons_and_bold_text() {
    let ctx = Context::default();
    for face in [
        Typeface::System,
        Typeface::Serif,
        Typeface::DmSans,
        Typeface::GoogleSans,
    ] {
        face.install(&ctx);
        let _ = ctx.run(RawInput::default(), |ctx| {
            ctx.fonts(|fonts| {
                for font in [
                    FontId::proportional(16.),
                    design::type_scale::title_small(),
                    bold(16.),
                    design::type_scale::emphasized(design::type_scale::display_medium()),
                    FontId::monospace(14.),
                ] {
                    for c in "→←↑↓↔↳⇒⇧⌘⌥⌫⏎↵•…—✓✔✗✘★☆⚠∞≠≤≥±∑√─│├└▶▸".chars()
                    {
                        assert!(
                            fonts.has_glyph(&font, c) && fonts.glyph_width(&font, c) > 1.,
                            "missing {c} in {face:?} {font:?}"
                        );
                    }
                    assert!(fonts.has_glyphs(&font, "Réglages français"));
                    assert!(fonts.has_glyphs(&font, "中文模型 · 免费 · 測試"));
                    assert!(fonts.has_glyphs(&design::symbol(16.), ic::CHECK));
                    for c in 'a'..='z' {
                        assert!(
                            fonts.glyph_width(&font, c) > 1.,
                            "invisible {c} in {face:?}"
                        );
                    }
                }
            });
        });
    }
}

#[test]
fn send_requires_an_exact_chord_and_preserves_multiline_input() {
    let ctx = Context::default();
    let command = Modifiers::CTRL | Modifiers::COMMAND;
    let _ = ctx.run(RawInput::default(), |ctx| {
        for ctrl_enter in [false, true] {
            let prefs = Preferences {
                ctrl_enter,
                ..Preferences::default()
            };
            for (modifiers, repeat, sent, retained) in [
                (Modifiers::NONE, false, !ctrl_enter, ctrl_enter),
                (command, false, ctrl_enter, !ctrl_enter),
                (Modifiers::SHIFT, false, false, true),
                (Modifiers::ALT, false, false, true),
                (command | Modifiers::SHIFT, false, false, true),
                (Modifiers::NONE, true, false, ctrl_enter),
                (command, true, false, !ctrl_enter),
            ] {
                ctx.input_mut(|input| {
                    input.events = vec![Event::Key {
                        key: Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat,
                        modifiers,
                    }];
                });
                assert_eq!(
                    prefs.consume_send(ctx),
                    sent,
                    "{ctrl_enter} {modifiers:?} {repeat}"
                );
                assert_eq!(ctx.input(|i| !i.events.is_empty()), retained);
                assert!(!prefs.consume_send(ctx));
            }
        }
    });
}

#[test]
fn language_segment_and_send_toggle_respond_to_clicks_in_a_narrow_panel() {
    let ctx = Context::default();
    let t = Theme::new(Color32::from_rgb(112, 76, 185), false, false);
    t.apply(&ctx);
    Typeface::DmSans.install(&ctx);
    let mut language = Language::Auto;
    let mut ctrl_enter = false;
    let mut targets = [Pos2::ZERO; 2];
    for click in [None, Some(0), Some(1)] {
        let mut input = RawInput::default();
        if let Some(index) = click {
            let pos = targets[index];
            input.events.push(Event::PointerMoved(pos));
            for pressed in [true, false] {
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
        }
        let _ = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(300.);
                targets[0] = ui
                    .scope(|ui| {
                        segments(
                            ui,
                            t,
                            &mut language,
                            [
                                (Language::Auto, "System"),
                                (Language::French, "Français"),
                                (Language::English, "English"),
                            ],
                        )
                    })
                    .response
                    .rect
                    .center();
                targets[1] = ui
                    .scope(|ui| {
                        toggle(ui, t, &mut ctrl_enter, "Envoyer avec Ctrl + Entrée");
                    })
                    .response
                    .rect
                    .center();
            });
        });
    }
    assert_eq!(language, Language::French);
    assert!(ctrl_enter);
}

#[test]
fn steps_per_turn_stepper_increments_and_decrements_within_bounds() {
    use egui::accesskit::{Action, ActionRequest};
    let ctx = Context::default();
    ctx.enable_accesskit();
    design::fonts(&ctx);
    let (bridge, mut peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    app.accounts.info = json!({"steps": 50});

    let run = |app: &mut Desktop, action_target: Option<egui::accesskit::NodeId>| {
        let mut input = RawInput::default();
        if let Some(target) = action_target {
            input
                .events
                .push(Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                }));
        }
        ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(360.);
                app.turn_budget(ui);
            });
        })
    };

    let out = run(&mut app, None);
    let find = |out: &FullOutput, label: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, n)| (n.label() == Some(label)).then_some(*id))
    };
    let has_text = |out: &FullOutput, text: &str| {
        out.shapes.iter().any(|s| match &s.shape {
            Shape::Text(t) => t.galley.job.text == text,
            _ => false,
        })
    };
    assert!(has_text(&out, "50"));
    let plus = find(&out, tr("Increase steps")).expect("Increase steps button");
    run(&mut app, Some(plus));
    let out = run(&mut app, None);
    assert!(has_text(&out, "55"));

    let minus = find(&out, tr("Decrease steps")).expect("Decrease steps button");
    run(&mut app, Some(minus));
    let out = run(&mut app, None);
    assert!(has_text(&out, "50"));

    // Lower bound clamps at MIN_STEPS (1).
    app.accounts.info = json!({"steps": MIN_STEPS});
    let out = run(&mut app, None);
    let minus_low = find(&out, tr("Decrease steps")).expect("Decrease button at min");
    run(&mut app, Some(minus_low));
    let out = run(&mut app, None);
    assert!(has_text(&out, &MIN_STEPS.to_string()));

    // Upper bound clamps at MAX_STEPS (500).
    app.accounts.info = json!({"steps": MAX_STEPS});
    let out = run(&mut app, None);
    let plus_high = find(&out, tr("Increase steps")).expect("Increase button at max");
    run(&mut app, Some(plus_high));
    let out = run(&mut app, None);
    assert!(has_text(&out, &MAX_STEPS.to_string()));

    // Auto is opt-in. Cycling a numeric limit cannot remove the cap.
    let auto = find(&out, tr("Auto steps")).expect("Auto steps toggle");
    run(&mut app, Some(auto));
    let out = run(&mut app, None);
    assert!(has_text(&out, tr("Auto")));
    assert_eq!(app.accounts.info["steps"], MAX_STEPS);
    assert!(peer.next().is_none());
    run(&mut app, Some(find(&out, tr("Apply")).unwrap()));
    let (id, method, params) = peer.next().expect("expected step settings");
    assert_eq!(method, "settings");
    assert_eq!(params, json!({"op":"steps","mode":"adaptive"}));
    app.handle_settings(id, Ok(json!({"steps":0})));
    let out = run(&mut app, None);
    assert!(has_text(&out, tr("Auto")));
    run(&mut app, Some(find(&out, tr("Auto steps")).unwrap()));
    let out = run(&mut app, None);
    assert!(has_text(&out, "120"));
}

#[test]
fn reset_preferences_syncs_global_permissions_when_bridge_not_restarted() {
    use egui::accesskit::{Action, ActionRequest};
    let (bridge, mut peer) = bridge::fixture::pair();
    let ctx = Context::default();
    ctx.enable_accesskit();
    design::fonts(&ctx);
    let prefs = Preferences {
        allow_read_outside_project: true,
        ..Default::default()
    };
    let mut app = Desktop::with_bridge(&ctx, PathBuf::from("chosen"), bridge, prefs);
    app.online = true;

    let mut click = None;
    for _frame in 0..4 {
        let mut input = RawInput::default();
        if let Some(target) = click.take() {
            input
                .events
                .push(Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                }));
        }
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| app.reset_preferences_button(ui, false));
        });
        if app.prefs != prefs {
            assert!(!prefs.needs_relaunch(&app.prefs));
            assert!(
                peer.next().is_none(),
                "must persist the selection before sync"
            );
            app.apply_saved_access(prefs, false);
            break;
        }
        let tree = out.platform_output.accesskit_update.unwrap();
        let button = tree
            .nodes
            .iter()
            .find(|(_, n)| {
                n.label() == Some(tr("Reset preferences")) || n.label() == Some(tr("Confirm reset"))
            })
            .map(|(id, _)| *id);
        if app.prefs.allow_read_outside_project {
            click = button;
        }
    }

    assert!(!app.prefs.allow_read_outside_project);
    let (_, method, params) = peer
        .next()
        .expect("expected global permissions sync RPC after reset");
    assert_eq!(method, "permissions");
    assert_eq!(params["scope"], "global");
    assert_eq!(params["mode"], "auto");
    assert_eq!(params["allow_read_outside_project"], false);
}

#[test]
fn live_permission_updates_refresh_the_inherited_mode_and_keep_the_bridge() {
    use crate::permissions::PermissionMode;
    let (bridge, mut peer) = bridge::fixture::pair();
    let ctx = Context::default();
    let mut app = Desktop::with_bridge(
        &ctx,
        PathBuf::from("chosen"),
        bridge,
        Preferences::default(),
    );
    app.online = true;
    app.session = "inherited".into();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("desktop.json");
    for mode in [
        PermissionMode::FullAccess,
        PermissionMode::Ask,
        PermissionMode::Auto,
    ] {
        let before = app.prefs;
        app.prefs.set_permission_mode(mode);
        assert!(!before.needs_relaunch(&app.prefs));
        app.prefs.write(&path).unwrap();
        let saved: Preferences = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.permission_mode, mode);
        app.apply_saved_access(before, false);
        assert_eq!(app.permissions.mode, before.permission_mode);
        assert!(!app.can_change_access());
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(method, "permissions");
        assert_eq!(params["scope"], "global");
        assert_eq!(params["mode"], mode.wire_name());
        peer.reply(
            id,
            &method,
            Ok(json!({"scope":"global","mode":mode.wire_name()})),
        );
        app.receive(&ctx);
        assert_eq!(app.permissions.mode, mode);
        assert!(!app.permissions.is_override);
        assert_eq!(peer.next().unwrap().1, "capabilities");
        assert!(peer.next().is_none());
    }

    // Resetting other startup options still needs a replacement bridge.
    let mut before = app.prefs;
    before.set_permission_mode(PermissionMode::FullAccess);
    before.review_enabled = Some(true);
    app.prefs = Preferences::default();
    assert!(before.needs_relaunch(&app.prefs));
    app.apply_saved_access(before, true);
    assert!(peer.next().is_none());
    assert!(app.sync_permissions_on_ready);
    assert_eq!(app.launch_prefs().pending_mode, Some(PermissionMode::Auto));
    assert_eq!(app.launch_prefs().exec_net_full, Some(false));
    peer.push(bridge::Notice::Ready);
    app.receive(&ctx);
    let (_, method, params) = peer.next().unwrap();
    assert_eq!(method, "permissions");
    assert_eq!(params["mode"], "auto");
}

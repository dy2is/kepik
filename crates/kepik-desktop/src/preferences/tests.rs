use super::*;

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
                        assert_eq!(r.corner_radius, CornerRadius::same(20));
                    }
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
    assert_eq!(prefs.typeface, Typeface::DmSans);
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
    for face in [Typeface::System, Typeface::Serif, Typeface::DmSans] {
        face.install(&ctx);
        let _ = ctx.run(RawInput::default(), |ctx| {
            ctx.fonts(|fonts| {
                for font in [FontId::proportional(16.), bold(16.)] {
                    assert!(fonts.has_glyphs(&font, "Réglages français"));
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

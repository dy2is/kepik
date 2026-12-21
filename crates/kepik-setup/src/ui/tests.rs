use super::*;

struct Screen {
    ctx: Context,
    view: View,
}

impl Screen {
    fn new(stage: Stage) -> Self {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let theme = crate::design::Theme::new(Color32::BLUE, false, false);
        theme.apply(&ctx);
        Self {
            ctx,
            view: View {
                theme,
                fr: false,
                desktop: false,
                uninstalling: false,
                installed: None,
                channel: ReleaseChannel::Stable,
                online: Online::Offline,
                path: r"C:\Users\Example\AppData\Local\Programs\Kepik".into(),
                stage,
                size_mb: 84.,
                info: String::new(),
            },
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 600.))),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            assert!(show(ctx, &mut self.view).is_none());
        })
    }

    fn click(&mut self, x: f32, y: f32) -> Option<Action> {
        let pos = pos2(x, y);
        let mut action = None;
        for pressed in [None, Some(true), Some(false)] {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 600.))),
                ..Default::default()
            };
            input.events.push(Event::PointerMoved(pos));
            if let Some(pressed) = pressed {
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let _ = self.ctx.run(input, |ctx| {
                if let Some(event) = show(ctx, &mut self.view) {
                    action = Some(event);
                }
            });
        }
        action
    }
}

#[test]
fn setup_radios_link_their_peers_and_report_selection_in_the_activation_frame() {
    use egui::accesskit::{Action as Assist, ActionRequest, Role, Toggled};
    let mut screen = Screen::new(Stage::Install);
    screen.ctx.enable_accesskit();
    screen.view.online = Online::Newer("v9.0.0".into());
    let request = |target, action| {
        Event::AccessKitActionRequest(ActionRequest {
            action,
            target,
            data: None,
        })
    };
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let initial = screen
        .frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap();
    let [en, fr, stable, preview, nightly] =
        ["EN", "FR", "Stable", "Preview", "Nightly"].map(|label| {
            let (id, node) = initial
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(label))
                .unwrap();
            assert_eq!(node.role(), Role::RadioButton);
            assert!(node.supports_action(Assist::Click));
            assert!(node.supports_action(Assist::Focus));
            *id
        });
    let output = screen.frame(vec![request(fr, Assist::Click)]);
    assert!(screen.view.fr);
    let tree = output.platform_output.accesskit_update.unwrap();
    for (id, group, checked) in [
        (en, vec![en, fr], false),
        (fr, vec![en, fr], true),
        (stable, vec![stable, preview, nightly], true),
        (preview, vec![stable, preview, nightly], false),
        (nightly, vec![stable, preview, nightly], false),
    ] {
        let (_, node) = tree.nodes.iter().find(|(k, _)| *k == id).unwrap();
        assert_eq!(node.radio_group(), group.as_slice());
        assert_eq!(
            node.toggled(),
            Some(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
        );
    }
    screen.frame(vec![request(stable, Assist::Focus)]);
    screen.frame(vec![]);
    let changed_preview = screen.frame(vec![key(Key::ArrowRight)]);
    assert_eq!(screen.view.channel, ReleaseChannel::Preview);
    assert_eq!(
        changed_preview
            .platform_output
            .accesskit_update
            .unwrap()
            .focus,
        preview
    );
    let changed = screen.frame(vec![key(Key::ArrowRight)]);
    assert_eq!(screen.view.channel, ReleaseChannel::Nightly);
    let tree = changed.platform_output.accesskit_update.unwrap();
    assert_eq!(tree.focus, nightly);
    let node = &tree.nodes.iter().find(|(id, _)| *id == nightly).unwrap().1;
    assert_eq!(node.toggled(), Some(Toggled::True));
    assert_eq!(node.description(), Some("Versions de développement"));
    let bounds = node.bounds().unwrap();
    // Reduced motion paints the selected shape and mark immediately.
    assert!(changed
        .shapes
        .iter()
        .any(|entry| matches!(&entry.shape, Shape::Text(t)
        if t.galley.text() == ic::CHECK && t.visual_bounding_rect().left() >= bounds.x0 as f32
        && t.visual_bounding_rect().right() <= bounds.x1 as f32
        && t.visual_bounding_rect().top() >= bounds.y0 as f32
        && t.visual_bounding_rect().bottom() <= bounds.y1 as f32)));
    assert!(!changed
        .shapes
        .iter()
        .any(|entry| matches!(&entry.shape, Shape::Text(t)
        if t.galley.text().contains("v9.0.0"))));
    screen.frame(vec![]);
    let tree = screen
        .frame(vec![key(Key::ArrowUp)])
        .platform_output
        .accesskit_update
        .unwrap();
    assert_eq!(tree.focus, preview);
    assert_eq!(screen.view.channel, ReleaseChannel::Preview);
    screen.frame(vec![]);
    let tree = screen
        .frame(vec![key(Key::ArrowUp)])
        .platform_output
        .accesskit_update
        .unwrap();
    assert_eq!(tree.focus, stable);
    assert_eq!(screen.view.channel, ReleaseChannel::Stable);
}

#[test]
fn narrow_french_channel_title_moves_above_all_choices() {
    let mut screen = Screen::new(Stage::Install);
    screen.view.fr = true;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(290., 240.))),
        ..Default::default()
    };
    let output = screen.ctx.run(input, |ctx| {
        CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
            assert_eq!(ui.available_width(), 290.);
            assert!(!releases(ui, &mut screen.view));
        });
    });
    let bounds = |label| {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .unwrap()
    };
    let title = bounds("Versions GitHub");
    let stable = bounds("Stable");
    let preview = bounds("Preview");
    let nightly = bounds("Nightly");
    assert!(
        title.bottom() < stable.top()
            && title.bottom() < preview.top()
            && title.bottom() < nightly.top()
    );
    assert!(
        bounds(ic::CHECK).right() < stable.left()
            && stable.right() < preview.left()
            && preview.right() < nightly.left()
    );
}

#[test]
fn progress_geometry_and_accessibility_follow_each_report_without_interpolation() {
    let mut screen = Screen::new(Stage::Working(0.));
    screen.ctx.enable_accesskit();
    screen.view.theme.motion = true;
    let t = screen.view.theme;
    let mut full = 0.;
    for (value, label) in [
        (0., "0%"),
        (0.25, "25%"),
        (0.875, "87%"),
        (0.999, "99%"),
        (1., "100%"),
    ] {
        screen.view.fr = value >= 0.5;
        if screen.view.fr {
            screen.view.stage = Stage::Downloading(value);
        }
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300., 160.))),
            ..Default::default()
        };
        let output = screen.ctx.run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                assert_eq!(ui.available_width(), 300.);
                progress(ui, &screen.view, value);
            });
        });
        let tree = output.platform_output.accesskit_update.unwrap();
        let node = &tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == accesskit::Role::ProgressIndicator)
            .unwrap()
            .1;
        assert_eq!(
            node.label(),
            Some(tr(
                screen.view.fr,
                "Installation progress",
                "Progression du téléchargement"
            ))
        );
        assert_eq!(node.min_numeric_value(), Some(0.));
        assert_eq!(node.max_numeric_value(), Some(100.));
        assert_eq!(node.numeric_value(), Some(f64::from(value * 100.)));
        assert_eq!(node.value(), Some(label));
        assert!(output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label)));
        let bar = |fill| {
            output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == fill && r.rect.height() == 4. => Some(r.rect),
                _ => None,
            })
        };
        if value == 0. {
            full = bar(t.accent).unwrap().width();
            assert!(bar(t.primary).is_none());
        } else {
            let active = bar(t.primary).unwrap();
            assert!((active.width() - full * value).abs() < 0.01);
            if value <= 0.875 {
                let track = bar(t.accent).unwrap();
                assert_eq!(track.left() - active.right(), 4.);
                assert_eq!(track.right() - active.left(), full);
            } else {
                assert!(bar(t.accent).is_none());
            }
        }
    }
}

#[test]
fn language_and_shortcut_are_independent_of_install() {
    let mut screen = Screen::new(Stage::Install);
    assert!(screen.click(720., 28.).is_none());
    assert!(screen.view.fr);
    assert!(screen.click(788., 430.).is_none());
    assert!(screen.view.desktop);
    assert!(matches!(screen.click(610., 364.), Some(Action::Browse)));
    for stage in [Stage::Install, Stage::Update, Stage::Repair] {
        screen.view.stage = stage;
        assert!(matches!(screen.click(610., 531.), Some(Action::Apply)));
    }
}

#[test]
fn busy_controls() {
    let mut screen = Screen::new(Stage::Working(0.35));
    for stage in [Stage::Working(0.35), Stage::Downloading(0.35)] {
        screen.view.stage = stage;
        for (x, y) in [(830., 28.), (610., 390.), (610., 531.)] {
            assert!(screen.click(x, y).is_none());
        }
    }
    screen.view.stage = Stage::Finished;
    assert!(matches!(screen.click(830., 28.), Some(Action::Close)));
}

#[test]
fn successful_handoff_closes_setup_without_vetoing_its_own_close() {
    use crate::{Event as WorkerEvent, Setup};
    use eframe::App;

    for stage in [Stage::Working(0.), Stage::Downloading(0.), Stage::Checking] {
        let Screen { ctx, view } = Screen::new(stage);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut setup = Setup {
            view,
            appearance: Default::default(),
            rx: Some(rx),
            mode: None,
            problem: None,
            releases: Default::default(),
            exit_cleanup: None,
        };
        let mut frame = eframe::Frame::_new_kittest();
        let mut tick = |close_requested: bool| {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 600.))),
                ..Default::default()
            };
            if close_requested {
                input
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(ViewportEvent::Close);
            }
            let output = ctx.run(input, |ctx| setup.update(ctx, &mut frame));
            output.viewport_output[&ViewportId::ROOT].commands.clone()
        };

        // A full progress bar alone cannot prove that the worker finished.
        if stage != Stage::Checking {
            tx.send(WorkerEvent::Progress(1.)).unwrap();
            assert!(tick(true).contains(&ViewportCommand::CancelClose));
        }
        tx.send(WorkerEvent::Opened(None)).unwrap();
        assert!(tick(false).contains(&ViewportCommand::Close));
        // eframe delivers our Close command as an input on a later frame.
        assert!(!tick(true).contains(&ViewportCommand::CancelClose));
        assert!(setup.rx.is_none());
    }
}

#[test]
fn launch_only_on_request_and_retry_after_error() {
    let mut screen = Screen::new(Stage::Current);
    assert!(matches!(screen.click(510., 531.), Some(Action::Apply)));
    assert!(matches!(screen.click(720., 531.), Some(Action::Launch)));
    screen.view.stage = Stage::Finished;
    assert!(matches!(screen.click(610., 531.), Some(Action::Launch)));
    screen.view.stage = Stage::Error;
    assert!(matches!(screen.click(610., 531.), Some(Action::Retry)));
    assert!(matches!(screen.click(610., 364.), Some(Action::Browse)));
}

#[test]
fn title_drag_anchors_the_pointer_and_excludes_controls() {
    let mut screen = Screen::new(Stage::Install);
    let point = pos2(427., 20.);
    let mut frame = |events: Vec<Event>| {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 600.))),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .outer_rect = Some(Rect::from_min_size(pos2(200., 120.), vec2(860., 600.)));
        let output = screen.ctx.run(input, |ctx| {
            show(ctx, &mut screen.view);
        });
        output.viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                ViewportCommand::OuterPosition(pos) => Some(*pos),
                _ => None,
            })
    };
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    assert_eq!(frame(vec![Event::PointerMoved(point)]), None);
    assert_eq!(frame(vec![press(point, true)]), None);
    let next = point + vec2(-20., 35.);
    assert_eq!(
        frame(vec![Event::PointerMoved(next)]),
        Some(pos2(180., 155.))
    );
    assert_eq!(frame(vec![]), None);
    frame(vec![press(next, false)]);
    let button = pos2(720., 28.);
    frame(vec![Event::PointerMoved(button)]);
    frame(vec![press(button, true)]);
    assert_eq!(
        frame(vec![Event::PointerMoved(button + vec2(-20., 35.))]),
        None
    );
}

#[test]
fn long_paths_show_the_destination_even_in_french() {
    let mut screen = Screen::new(Stage::Install);
    screen.view.fr = true;
    screen.view.path =
        r"C:\Users\Étienne\Documents\A long folder name\An even longer name\Local/Programs/Kepik"
            .into();
    let output = screen.ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 600.))),
            ..Default::default()
        },
        |ctx| {
            show(ctx, &mut screen.view);
        },
    );
    assert!(output.shapes.iter().any(|shape| {
        if let Shape::Text(shape) = &shape.shape {
            let path = shape.galley.text();
            return path.starts_with("C:\\…") && path.ends_with(r"\Programs\Kepik");
        }
        false
    }));
}

#[test]
fn action_labels_and_progress_fit_both_languages() {
    let mut screen = Screen::new(Stage::Install);
    for (stage, en, fr) in [
        (
            Stage::Install,
            &format!("Install v{}", kepik_updates::build_version())[..],
            &format!("Installer v{}", kepik_updates::build_version())[..],
        ),
        (
            Stage::Update,
            &format!("Update v{}", kepik_updates::build_version())[..],
            &format!("Mettre à jour v{}", kepik_updates::build_version())[..],
        ),
        (
            Stage::Repair,
            &format!("Repair v{}", kepik_updates::build_version())[..],
            &format!("Réparer v{}", kepik_updates::build_version())[..],
        ),
        (Stage::Current, "Open Kepik", "Ouvrir Kepik"),
        (Stage::Current, "Create shortcuts", "Créer les raccourcis"),
        (Stage::Working(0.35), "35%", "35%"),
        (Stage::Downloading(0.92), "92%", "92%"),
        (Stage::Finished, "Open Kepik", "Ouvrir Kepik"),
        (Stage::Error, "Try again", "Réessayer"),
        (Stage::UninstallConfirm, "Uninstall", "Désinstaller"),
        (Stage::UninstallConfirm, "Cancel", "Annuler"),
        (Stage::Uninstalling(0.45), "45%", "45%"),
        (Stage::Uninstalled, "Close", "Fermer"),
    ] {
        screen.view.uninstalling = matches!(
            stage,
            Stage::UninstallConfirm | Stage::Uninstalling(_) | Stage::Uninstalled
        );
        screen.view.stage = stage;
        for (french, label) in [(true, fr), (false, en)] {
            screen.view.fr = french;
            let output = screen.ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 600.))),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &mut screen.view);
                },
            );
            assert!(
                output.shapes.iter().any(|entry| {
                    if let Shape::Text(text) = &entry.shape {
                        return text.galley.text() == label
                            && entry.clip_rect.contains_rect(text.visual_bounding_rect());
                    }
                    false
                }),
                "missing or clipped {label}"
            );
        }
    }
}

#[test]
fn github_download_is_independent_of_local_installation() {
    let mut screen = Screen::new(Stage::Install);
    let label_center = |s: &mut Screen, label: &str| {
        let out = s.frame(vec![]);
        out.shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap()
    };
    let nightly_pos = label_center(&mut screen, "Nightly");
    let preview_pos = label_center(&mut screen, "Preview");
    let stable_pos = label_center(&mut screen, "Stable");

    assert!(screen.click(nightly_pos.x, nightly_pos.y).is_none());
    assert_eq!(screen.view.channel, ReleaseChannel::Nightly);
    for status in [
        Online::Checking,
        Online::Missing,
        Online::Offline,
        Online::Unknown,
        Online::Latest("v0.6.0".into()),
        Online::Ahead("v0.5.0".into()),
    ] {
        screen.view.online = status;
        assert!(screen.click(610., 291.).is_none());
        assert!(matches!(screen.click(610., 531.), Some(Action::Apply)));
    }
    screen.view.online = Online::Newer("v0.7.0-nightly.20261214".into());
    assert!(matches!(screen.click(610., 291.), Some(Action::Download)));
    assert!(matches!(screen.click(610., 531.), Some(Action::Apply)));
    assert!(screen.click(preview_pos.x, preview_pos.y).is_none());
    assert_eq!(screen.view.channel, ReleaseChannel::Preview);
    assert!(screen.click(stable_pos.x, stable_pos.y).is_none());
    assert_eq!(screen.view.channel, ReleaseChannel::Stable);
    screen.view.online = Online::Ahead("v0.5.0".into());
    assert!(matches!(screen.click(610., 291.), Some(Action::Download)));
    screen.view.stage = Stage::Working(0.35);
    assert!(screen.click(610., 291.).is_none());
    assert!(screen.click(nightly_pos.x, nightly_pos.y).is_none());
    assert_eq!(screen.view.channel, ReleaseChannel::Stable);
}

#[test]
fn french_nightly_download_is_visible_before_the_folder() {
    let mut screen = Screen::new(Stage::Repair);
    screen.view.fr = true;
    screen.view.channel = ReleaseChannel::Nightly;
    screen.view.installed = Some("v0.6.0".into());
    let version = "v0.7.0-nightly.20261214+ab123cd";
    screen.view.online = Online::Newer(version.into());
    let output = screen.ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 600.))),
            ..Default::default()
        },
        |ctx| {
            show(ctx, &mut screen.view);
        },
    );
    let bounds = |label: &str| {
        output
            .shapes
            .iter()
            .find_map(|entry| {
                if let Shape::Text(text) = &entry.shape {
                    if text.galley.text() == label {
                        let r = text.visual_bounding_rect();
                        assert!(entry.clip_rect.contains_rect(r));
                        return Some(r);
                    }
                }
                None
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    let download = bounds(&format!("Obtenir {version}"));
    assert!(download.top() > bounds("Nightly").bottom());
    assert!(download.bottom() < bounds("Dossier d’installation").top());
}

#[test]
fn incomplete_package_cannot_apply_or_change_destination() {
    let mut screen = Screen::new(Stage::Incomplete);
    screen.view.online = Online::Newer("v9.0.0".into());
    for fr in [true, false] {
        screen.view.fr = fr;
        screen.view.info = crate::Problem::Package.describe(fr).into();
        assert!(screen.click(610., 364.).is_none());
        assert!(matches!(screen.click(610., 531.), Some(Action::Retry)));
    }
}

#[test]
fn uninstall_confirm_shows_preserved_data_notice_and_triggers_actions() {
    let mut screen = Screen::new(Stage::UninstallConfirm);
    screen.view.uninstalling = true;
    screen.view.installed = Some("v0.6.0+preview.21".into());
    let output = screen.frame(vec![]);
    assert!(output.shapes.iter().any(|entry| {
        matches!(&entry.shape, Shape::Text(t) if t.galley.text().contains("~/.kepik"))
    }));
    // Folder is non-editable during uninstall.
    assert!(screen.click(610., 270.).is_none());
    assert!(matches!(screen.click(480., 531.), Some(Action::Close)));
    assert!(matches!(screen.click(700., 531.), Some(Action::Uninstall)));
    screen.view.stage = Stage::Uninstalled;
    assert!(matches!(screen.click(610., 531.), Some(Action::Close)));
}

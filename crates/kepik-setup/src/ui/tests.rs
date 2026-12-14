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
                installed: None,
                nightly: false,
                online: Online::Offline,
                path: r"C:\Users\Example\AppData\Local\Programs\Kepik".into(),
                stage,
                size_mb: 84.,
                info: String::new(),
            },
        }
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
            concat!("Install v", env!("CARGO_PKG_VERSION")),
            concat!("Installer v", env!("CARGO_PKG_VERSION")),
        ),
        (
            Stage::Update,
            concat!("Update v", env!("CARGO_PKG_VERSION")),
            concat!("Mettre à jour v", env!("CARGO_PKG_VERSION")),
        ),
        (
            Stage::Repair,
            concat!("Repair v", env!("CARGO_PKG_VERSION")),
            concat!("Réparer v", env!("CARGO_PKG_VERSION")),
        ),
        (Stage::Current, "Open Kepik", "Ouvrir Kepik"),
        (Stage::Current, "Create shortcuts", "Créer les raccourcis"),
        (Stage::Working(0.35), "35%", "35%"),
        (Stage::Downloading(0.92), "92%", "92%"),
        (Stage::Finished, "Open Kepik", "Ouvrir Kepik"),
        (Stage::Error, "Try again", "Réessayer"),
    ] {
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
    assert!(screen.click(770., 246.).is_none());
    assert!(screen.view.nightly);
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
    assert!(screen.click(683., 246.).is_none());
    assert!(!screen.view.nightly);
    screen.view.online = Online::Ahead("v0.5.0".into());
    assert!(matches!(screen.click(610., 291.), Some(Action::Download)));
    screen.view.stage = Stage::Working(0.35);
    assert!(screen.click(610., 291.).is_none());
    assert!(screen.click(770., 246.).is_none());
    assert!(!screen.view.nightly);
}

#[test]
fn french_nightly_download_is_visible_before_the_folder() {
    let mut screen = Screen::new(Stage::Repair);
    screen.view.fr = true;
    screen.view.nightly = true;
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

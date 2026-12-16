use super::*;
use egui::accesskit::{Action, ActionRequest, NodeId, Role, Toggled};

const SYSTEM: Color32 = Color32::from_rgb(112, 76, 185);

#[test]
fn legacy_names_and_cmf_sources_round_trip_without_affecting_other_variants() {
    let mut prefs: Preferences = serde_json::from_str(r#"{"color_style":"tonal"}"#).unwrap();
    assert_eq!(prefs.color_style, ColorStyle::Tonal);
    assert_eq!(prefs.cmf_accent, None);
    assert_eq!(serde_json::to_value(prefs).unwrap()["color_style"], "tonal");
    let mut seen = std::collections::HashSet::new();
    for style in ColorStyle::ALL {
        assert!(seen.insert(style.variant()));
        prefs.color_style = style;
        prefs.cmf_accent = None;
        let single = prefs.theme(SYSTEM, false);
        prefs.cmf_accent = Some(Accent::Lagoon);
        let saved = serde_json::to_vec(&prefs).unwrap();
        let copied: Preferences = serde_json::from_slice(&saved).unwrap();
        assert_eq!(copied, prefs);
        let actual = copied.theme(SYSTEM, false);
        assert_eq!(single.primary, actual.primary);
        assert_eq!(single.tertiary != actual.tertiary, style == ColorStyle::Cmf);
    }
    assert_eq!(seen.len(), 10);
}

#[test]
fn previews_reuse_the_resolved_palette_and_track_all_color_inputs() {
    let ctx = Context::default();
    let mut prefs = Preferences::default();
    let light = prefs.palette(SYSTEM, false).samples(&ctx);
    for (index, style) in ColorStyle::ALL.into_iter().enumerate() {
        prefs.color_style = style;
        prefs.reduce_motion = !prefs.reduce_motion;
        assert!(Arc::ptr_eq(
            &light,
            &prefs.palette(SYSTEM, false).samples(&ctx)
        ));
        assert_eq!(light[index], Sample::from(prefs.theme(SYSTEM, false)));
    }
    let dark = prefs.palette(SYSTEM, true).samples(&ctx);
    assert_ne!(dark, light);
    let other = prefs.palette(Color32::BLUE, true).samples(&ctx);
    assert_ne!(other, dark);
    prefs.contrast = Contrast::High;
    let high = prefs.palette(Color32::BLUE, true).samples(&ctx);
    assert_ne!(high, other);
    prefs.cmf_accent = Some(Accent::Rose);
    let dual = prefs.palette(Color32::BLUE, true).samples(&ctx);
    for (i, style) in ColorStyle::ALL.into_iter().enumerate() {
        assert_eq!(dual[i] != high[i], style == ColorStyle::Cmf);
    }
}

fn draw(ctx: &Context, prefs: &mut Preferences, width: f32, click: Option<NodeId>) -> FullOutput {
    let mut input = RawInput::default();
    if let Some(target) = click {
        input
            .events
            .push(Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            }));
    }
    let t = prefs.theme(SYSTEM, false);
    ctx.run(input, |ctx| {
        CentralPanel::default().show(ctx, |ui| {
            let bounds = ui
                .scope(|ui| {
                    ui.set_width(width);
                    prefs.color_picker(ui, t, SYSTEM, false);
                })
                .response
                .rect;
            assert!(bounds.width() <= width + 0.5, "{bounds:?}");
        });
    })
}

fn node<'a>(out: &'a FullOutput, name: &str) -> (NodeId, &'a egui::accesskit::Node) {
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let (id, node) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name))
        .unwrap_or_else(|| panic!("missing accessible control {name}"));
    (*id, node)
}

#[test]
fn the_picker_exposes_ten_described_choices_and_an_optional_cmf_source() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    design::fonts(&ctx);
    let mut prefs = Preferences {
        reduce_motion: true,
        ..Default::default()
    };
    prefs.theme(SYSTEM, false).apply(&ctx);
    for width in [262., 312., 440.] {
        let out = draw(&ctx, &mut prefs, width, None);
        for style in ColorStyle::ALL {
            let (_, option) = node(&out, style.title());
            assert_eq!(option.role(), Role::RadioButton);
            assert_eq!(option.description(), Some(style.detail()));
            assert!(option.supports_action(Action::Focus));
            assert!(option.supports_action(Action::Click));
            let bounds = option.bounds().unwrap();
            assert!(bounds.y1 - bounds.y0 >= 48.);
            assert!(out.shapes.iter().any(|entry| matches!(&entry.shape,
                Shape::Text(txt) if txt.galley.job.text == style.title())));
        }
    }
    let mut out = draw(&ctx, &mut prefs, 312., None);
    for style in ColorStyle::ALL {
        let target = node(&out, style.title()).0;
        out = draw(&ctx, &mut prefs, 312., Some(target));
        assert_eq!(prefs.color_style, style);
        for candidate in ColorStyle::ALL {
            let expected = if candidate == style {
                Toggled::True
            } else {
                Toggled::False
            };
            assert_eq!(node(&out, candidate.title()).1.toggled(), Some(expected));
        }
        assert_eq!(
            out.shapes
                .iter()
                .filter(|entry| matches!(&entry.shape,
            Shape::Text(txt) if txt.galley.job.text == ic::CHECK))
                .count(),
            1
        );
    }
    assert_eq!(prefs.color_style, ColorStyle::Cmf);
    let second = node(&out, tr("Use a second accent")).0;
    let enabled = draw(&ctx, &mut prefs, 312., Some(second));
    assert_eq!(prefs.cmf_accent, Some(Accent::Lagoon));
    let rose = node(
        &enabled,
        &format!("{}, {}", tr("Second accent"), Accent::Rose.label()),
    )
    .0;
    let changed = draw(&ctx, &mut prefs, 312., Some(rose));
    assert_eq!(prefs.cmf_accent, Some(Accent::Rose));
    let second = node(&changed, tr("Use a second accent")).0;
    draw(&ctx, &mut prefs, 312., Some(second));
    assert_eq!(prefs.cmf_accent, None);
}

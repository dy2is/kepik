use super::*;
use design::{shape, type_scale};
use std::collections::BTreeSet;

mod details;

/// Labels on the wire identify a route. A matching model ID alone is not
/// evidence that a different connection is active.
pub(super) fn same_route(info: &Value, route: &str, source: &str) -> bool {
    let expected = match source {
        "" => "Default",
        "chatgpt" => "Using ChatGPT plan",
        "openai" => "OpenAI API",
        "anthropic" => "Anthropic API",
        "google" => "Gemini API (text)",
        "openrouter" => "OpenRouter credits",
        "compatible" => "Compatible API",
        id if id.starts_with("custom-") => return false,
        _ => {
            let Some(name) = info["presets"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["id"] == source))
                .and_then(|p| p["label"].as_str())
            else {
                return false;
            };
            name
        }
    };
    !route.is_empty() && route == expected
}

struct Model<'a> {
    id: &'a str,
    title: String,
    data: &'a Value,
}

fn sections<'a>(models: &'a [Value], query: &str, recent: &[&str]) -> [Vec<Model<'a>>; 2] {
    let mut groups = [Vec::new(), Vec::new()];
    for model in models {
        let Some(id) = model["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let title = model["label"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != id)
            .map(str::to_owned)
            .unwrap_or_else(|| pretty(id));
        if !query.is_empty() && !details::matches(model, &title, id, query) {
            continue;
        }
        let in_recent = query.is_empty() && recent.contains(&id);
        groups[usize::from(!in_recent)].push(Model {
            id,
            title,
            data: model,
        });
    }
    groups[0].sort_by_key(|model| recent.iter().position(|id| id == &model.id));
    groups
}

pub(super) fn show(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    recent: &[&str],
    active: Option<&str>,
) -> Option<String> {
    draw(ui, t, models, query, recent, active, Mode::Pick)
}

enum Mode<'a> {
    Pick,
    Preview(&'a mut BTreeSet<String>),
    Custom(&'a BTreeSet<String>),
}

pub(crate) fn preview(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    hidden: &mut BTreeSet<String>,
) {
    draw(ui, t, models, query, &[], None, Mode::Preview(hidden));
}

pub(super) fn custom(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    recent: &[&str],
    active: Option<&str>,
    added: &BTreeSet<String>,
) -> Option<String> {
    draw(ui, t, models, query, recent, active, Mode::Custom(added))
}

fn draw(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    recent: &[&str],
    active: Option<&str>,
    mut mode: Mode<'_>,
) -> Option<String> {
    let [recent, others] = sections(models, query, recent);
    if recent.is_empty() && others.is_empty() {
        panels::subtitle(
            ui,
            t,
            if models.is_empty() {
                tr("No models available.")
            } else {
                tr("No matches. Try a shorter name.")
            },
        );
        return None;
    }
    let mut picked = None;
    let rest = if recent.is_empty() {
        tr("All models")
    } else {
        tr("More models")
    };
    for (heading, entries) in [(tr("Recent"), recent), (rest, others)] {
        if entries.is_empty() {
            continue;
        }
        if query.is_empty() {
            ui.label(
                RichText::new(heading)
                    .font(type_scale::title_small())
                    .color(t.primary),
            );
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = shape::GAP;
            for (index, model) in entries.iter().enumerate() {
                // Collapsed rows have fixed height. Avoid building thousands
                // of offscreen icon buttons in large provider catalogs.
                let open = ui.make_persistent_id(("details", model.id));
                let expanded = ui.data(|d| d.get_temp::<bool>(open).unwrap_or_default());
                if entries.len() > 100 && !expanded {
                    let size = vec2(ui.available_width(), 72.);
                    let cell = Rect::from_min_size(ui.next_widget_position(), size);
                    if !ui.clip_rect().expand(150.).intersects(cell) {
                        ui.allocate_space(size);
                        continue;
                    }
                }
                let selected = active == Some(model.id);
                let info = !matches!(mode, Mode::Pick) || details::reported(model.data);
                let preview = matches!(mode, Mode::Preview(_)) || model.data["chat"] == false;
                let new = matches!(mode,Mode::Custom(added) if added.contains(model.id));
                let title = if matches!(&mode,Mode::Preview(hidden) if hidden.contains(model.id)) {
                    format!("{} · {}", tr("Hidden"), model.title)
                } else if new {
                    format!("{} · {}", tr("New"), model.title)
                } else {
                    model.title.clone()
                };
                let summary = if info {
                    details::summary(model.data)
                } else {
                    model.id.into()
                };
                let row = preferences::Item {
                    title: &title,
                    detail: &summary,
                    selected: Some(selected),
                };
                ui.push_id(model.id, |ui| {
                    let edges = (index == 0, index + 1 == entries.len());
                    let render = |ui: &mut Ui| {
                        row.show(ui, t, edges, |ui, center, _| {
                            let ink = if selected {
                                Theme {
                                    primary: t.on_accent,
                                    text: t.on_accent,
                                    ..t
                                }
                            } else {
                                t
                            };
                            mark(ui, ink, model.id, center);
                        })
                    };
                    let mut disclosure = None;
                    let response = if info {
                        ui.horizontal(|ui| {
                            let width =
                                (ui.available_width() - 48. - ui.spacing().item_spacing.x).max(1.);
                            let response = ui
                                .allocate_ui(vec2(width, 72.), |ui| {
                                    ui.set_width(width);
                                    render(ui)
                                })
                                .inner;
                            disclosure =
                                Some(ui.allocate_exact_size(Vec2::splat(48.), Sense::click()));
                            response
                        })
                        .inner
                    } else {
                        render(ui)
                    };
                    let clicked = response.clicked();
                    if clicked && !preview {
                        picked = Some(model.id.to_owned());
                    }
                    if let Some((rect, button)) = disclosure {
                        // Read pointer state before taking the egui data write lock.
                        let expanded = if button.clicked() || (preview && clicked) {
                            ui.data_mut(|d| d.insert_temp(open, !expanded));
                            !expanded
                        } else {
                            expanded
                        };
                        let label = format!("{} · {}", tr("Model details"), model.id);
                        button.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::Button, button.enabled(), &label)
                        });
                        ui.ctx()
                            .accesskit_node_builder(button.id, |node| node.set_expanded(expanded));
                        if preview {
                            ui.ctx().accesskit_node_builder(response.id, |node| {
                                node.set_expanded(expanded)
                            });
                        }
                        if ui.is_rect_visible(rect) {
                            let ink = if expanded { t.primary } else { t.muted };
                            let circle = rect.shrink(4.);
                            let state = design::Interaction::sample(&button, t);
                            state.paint(
                                ui.painter(),
                                circle,
                                shape::full(circle.height()).into(),
                                ink,
                                t.primary,
                            );
                            let turn = design::motion::Spring::FastSpatial.sample(
                                ui.ctx(),
                                open.with("turn"),
                                expanded,
                                t.motion,
                            );
                            design::motion::chevron(ui.painter(), rect.center(), turn, ink);
                        }
                        button
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(label);
                        if expanded {
                            if let Mode::Preview(hidden) = &mut mode {
                                let mut visible = !hidden.contains(model.id);
                                if design::toggle(ui, t, &mut visible, tr("Show in model picker")) {
                                    if visible {
                                        hidden.remove(model.id);
                                    } else {
                                        hidden.insert(model.id.to_owned());
                                    }
                                }
                            }
                            details::show(ui, t, model.data);
                        }
                    }
                    response.on_hover_text(model.id);
                });
            }
        });
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_connection_requires_an_exact_daemon_route() {
        let info = json!({"presets":[{"id":"my-plan","label":"A plan"}]});
        assert!(same_route(&info, "Default", ""));
        assert!(same_route(&info, "A plan", "my-plan"));
        assert!(!same_route(&info, "Default", "my-plan"));
        assert!(!same_route(&info, "A plan", "unknown"));
        assert!(!same_route(&info, "", ""));
        assert!(same_route(&info, "Using ChatGPT plan", "chatgpt"));
        assert!(!same_route(&info, "OpenAI API", "chatgpt"));
    }

    #[test]
    fn recent_models_are_distinct_and_select_by_wire_id_even_when_labels_match() {
        let models = [
            json!({"id":"a/chat","label":"Chat"}),
            json!({"id":"b/chat","label":"Chat"}),
            json!({"id":"c/chat","label":"Chat"}),
        ];
        let recent = ["b/chat", "a/chat"];
        let [first, rest] = sections(&models, "", &recent);
        assert_eq!(first.iter().map(|m| m.id).collect::<Vec<_>>(), recent);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, "c/chat");
        let [first, rest] = sections(&models, "a/chat", &recent);
        assert!(first.is_empty());
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, "a/chat");
    }

    #[test]
    fn the_active_model_has_one_check_and_clicking_its_neighbor_returns_the_exact_id() {
        use egui::accesskit::{Action, Role, Toggled};
        let ctx = Context::default();
        ctx.enable_accesskit();
        design::fonts(&ctx);
        let t = Theme::new(Color32::BLUE, false, false);
        t.apply(&ctx);
        let models = [
            json!({"id":"first/model","label":"A model"}),
            json!({"id":"second/model","label":"A model"}),
        ];
        let mut point = Pos2::ZERO;
        let mut picked = None;
        for click in [false, true] {
            let mut input = RawInput::default();
            if click {
                input.events.push(Event::PointerMoved(point));
                for pressed in [true, false] {
                    input.events.push(Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(344.);
                    picked = show(ui, t, &models, "", &["first/model"], Some("first/model"));
                });
            });
            let checks = output
                .shapes
                .iter()
                .filter(|s| {
                    matches!(&s.shape,
                Shape::Text(txt) if txt.galley.job.text == ic::CHECK)
                })
                .count();
            assert_eq!(checks, 1);
            if !click {
                let tree = output.platform_output.accesskit_update.as_ref().unwrap();
                for (id, state) in [
                    ("first/model", Toggled::True),
                    ("second/model", Toggled::False),
                ] {
                    let label = format!("A model, {id}");
                    let (_, node) = tree
                        .nodes
                        .iter()
                        .find(|(_, n)| n.label() == Some(label.as_str()))
                        .unwrap();
                    assert_eq!(node.role(), Role::RadioButton);
                    assert_eq!(node.toggled(), Some(state));
                    assert!(node.supports_action(Action::Focus));
                    assert!(node.supports_action(Action::Click));
                }
            }
            point = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(txt) if txt.galley.job.text == "second/model" => {
                        Some(txt.pos + txt.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .expect("complete wire ID");
        }
        assert_eq!(picked.as_deref(), Some("second/model"));
    }
}

use super::*;
use design::{shape, type_scale};
use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

mod details;
pub(super) use details::show as facts;

/// Changes to these must reach the cached rows too.
const DETAILS: [&str; 10] = [
    "input_modalities",
    "output_modalities",
    "reasoning_configurable",
    "reasoning_protocol",
    "reasoning_levels",
    "reasoning_default",
    "reasoning_field",
    "reasoning_origin",
    "overrides",
    "reported",
];

pub(super) const FLAGS: [(&str, &str); 8] = [
    ("vision", "Images"),
    ("video", "Video"),
    ("audio", "Audio"),
    ("file", "PDF files"),
    ("tools", "Tools"),
    ("reasoning", "Reasoning"),
    ("streaming", "Streaming"),
    ("structured_output", "Structured output"),
];

#[derive(Clone)]
pub(super) struct PreparedModel {
    pub(super) index: usize,
    pub(super) id: String,
    pub(super) title: String,
    pub(super) searchable: String,
    pub(super) summary: String,
    pub(super) reported: bool,
    pub(super) disabled_chat: bool,
}

#[derive(Clone)]
pub(super) struct CatalogIndex {
    pub(super) recent: Vec<usize>,
    pub(super) others: Vec<usize>,
    pub(super) items: Arc<Vec<PreparedModel>>,
}

#[derive(Clone, Default)]
struct CatalogCache {
    base_hash: Option<u64>,
    base: Option<Arc<Vec<PreparedModel>>>,
    filter_key: Option<(u64, String, u64)>,
    index: Option<Arc<CatalogIndex>>,
    #[cfg(test)]
    base_builds: usize,
    #[cfg(test)]
    filter_builds: usize,
}

pub(super) fn models_hash(models: &[Value]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    preferences::locale::is_french().hash(&mut h);
    models.len().hash(&mut h);
    for model in models {
        model["id"].as_str().hash(&mut h);
        model["label"].as_str().hash(&mut h);
        model["chat"].as_bool().hash(&mut h);
        model["manual"].as_bool().hash(&mut h);
        model["context_length"].as_u64().hash(&mut h);
        model["max_input_tokens"].as_u64().hash(&mut h);
        model["max_output_tokens"].as_u64().hash(&mut h);
        for (k, _) in FLAGS {
            model[k].as_bool().hash(&mut h);
        }
        for (i, key) in DETAILS.iter().enumerate() {
            if !model[key].is_null() {
                (i, &model[key]).hash(&mut h);
            }
        }
    }
    h.finish()
}

fn build_prepared(models: &[Value]) -> Vec<PreparedModel> {
    let mut out = Vec::with_capacity(models.len());
    for (index, model) in models.iter().enumerate() {
        let Some(id) = model["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let title = model["label"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != id)
            .map(str::to_owned)
            .unwrap_or_else(|| pretty(id));
        let mut searchable = format!("{title} {id}");
        for (key, label) in FLAGS {
            if model[key] == true {
                searchable.push_str(&format!(" {key} {}", tr(label)));
            }
        }
        if let Some(n) = model["context_length"].as_u64() {
            searchable.push_str(&format!(" {n}"));
        }
        let disabled_chat = model["chat"] == false;
        out.push(PreparedModel {
            index,
            id: id.to_owned(),
            title,
            searchable: searchable.to_lowercase(),
            summary: details::summary(model),
            reported: details::reported(model),
            disabled_chat,
        });
    }
    out
}

pub(super) fn cached_index(
    ctx: &Context,
    models: &[Value],
    query: &str,
    recent: &[&str],
) -> Arc<CatalogIndex> {
    let m_hash = models_hash(models);
    let mut r_h = std::collections::hash_map::DefaultHasher::new();
    recent.hash(&mut r_h);
    let recent_hash = r_h.finish();
    let cache_id = Id::new("kepik.catalog_index_cache");
    let query_lower = query.to_lowercase();

    let hit = ctx.data(|d| {
        d.get_temp::<CatalogCache>(cache_id).and_then(|c| {
            c.filter_key
                .as_ref()
                .filter(|(mh, q, rh)| *mh == m_hash && q == &query_lower && *rh == recent_hash)
                .and(c.index.clone())
        })
    });
    if let Some(index) = hit {
        return index;
    }
    let _ = details::matches as fn(&Value, &str, &str, &str) -> bool;

    let base = ctx
        .data(|d| {
            d.get_temp::<CatalogCache>(cache_id)
                .and_then(|c| (c.base_hash == Some(m_hash)).then_some(c.base).flatten())
        })
        .unwrap_or_else(|| {
            let built = Arc::new(build_prepared(models));
            ctx.data_mut(|d| {
                let c = d.get_temp_mut_or_default::<CatalogCache>(cache_id);
                c.base_hash = Some(m_hash);
                c.base = Some(Arc::clone(&built));
                #[cfg(test)]
                {
                    c.base_builds += 1;
                }
            });
            built
        });

    let words: Vec<&str> = query_lower.split_whitespace().collect();
    let mut recent_pos: HashMap<&str, usize> = HashMap::with_capacity(recent.len());
    for (pos, &id) in recent.iter().enumerate() {
        recent_pos.entry(id).or_insert(pos);
    }

    let mut recent_rows = Vec::new();
    let mut other_rows = Vec::new();
    for (item_idx, item) in base.iter().enumerate() {
        if !words.is_empty() && !words.iter().all(|w| item.searchable.contains(w)) {
            continue;
        }
        if words.is_empty() {
            if let Some(&pos) = recent_pos.get(item.id.as_str()) {
                recent_rows.push((pos, item_idx));
                continue;
            }
        }
        other_rows.push(item_idx);
    }
    recent_rows.sort_by_key(|(pos, _)| *pos);
    let recent_indices: Vec<usize> = recent_rows.into_iter().map(|(_, i)| i).collect();

    let built = Arc::new(CatalogIndex {
        recent: recent_indices,
        others: other_rows,
        items: base,
    });
    ctx.data_mut(|d| {
        let c = d.get_temp_mut_or_default::<CatalogCache>(cache_id);
        c.filter_key = Some((m_hash, query_lower, recent_hash));
        c.index = Some(Arc::clone(&built));
        #[cfg(test)]
        {
            c.filter_builds += 1;
        }
    });
    built
}

/// Labels on the wire identify a route. A matching model ID alone is not
/// evidence that a different connection is active.
pub(super) fn same_route(info: &Value, route: &str, source: &str) -> bool {
    (source == "google" && route == "Gemini API (text)")
        || (!route.is_empty()
            && !source.starts_with("custom-")
            && Some(route) == route_label(info, source))
}

pub(super) fn route_label<'a>(info: &'a Value, source: &str) -> Option<&'a str> {
    Some(match source {
        "" => "Default",
        "chatgpt" => "Using ChatGPT plan",
        "openai" => "OpenAI API",
        "anthropic" => "Anthropic API",
        "google" => "Gemini API",
        "openrouter" => "OpenRouter credits",
        "compatible" => "Compatible API",
        _ => info["presets"]
            .as_array()?
            .iter()
            .find(|row| row["id"] == source)?["label"]
            .as_str()?,
    })
}

#[cfg(test)]
struct Model<'a> {
    id: &'a str,
}

#[cfg(test)]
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
        groups[usize::from(!in_recent)].push(Model { id });
    }
    groups[0].sort_by_key(|model| recent.iter().position(|id| id == &model.id));
    groups
}

#[cfg(test)]
fn show(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    recent: &[&str],
    active: Option<&str>,
) -> Option<String> {
    let edits = Edits::default();
    match pick(ui, t, models, query, recent, active, None, ("", &edits)) {
        Some(Choice::Pick(id)) => Some(id),
        _ => None,
    }
}

pub(crate) enum Choice {
    Pick(String),
    Edit(String, serde_json::Map<String, Value>),
}

enum Mode<'a> {
    /// The models added since the last refresh of a custom catalog.
    Pick(Option<&'a BTreeSet<String>>),
    /// The models to hide.
    Preview(&'a mut BTreeSet<String>),
}

pub(crate) fn preview(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    hidden: &mut BTreeSet<String>,
    edits: &mut Edits,
) {
    let mode = Mode::Preview(hidden);
    if let Some(Choice::Edit(model, patch)) =
        draw(ui, t, models, query, (&[], None), mode, ("", edits))
    {
        edits.add("", &model, patch);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pick(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    recent: &[&str],
    active: Option<&str>,
    added: Option<&BTreeSet<String>>,
    edits: (&str, &Edits),
) -> Option<Choice> {
    let mode = Mode::Pick(added);
    draw(ui, t, models, query, (recent, active), mode, edits)
}

fn draw(
    ui: &mut Ui,
    t: Theme,
    models: &[Value],
    query: &str,
    (recent, active): (&[&str], Option<&str>),
    mut mode: Mode<'_>,
    (provider, edits): (&str, &Edits),
) -> Option<Choice> {
    let index = cached_index(ui.ctx(), models, query, recent);
    if index.recent.is_empty() && index.others.is_empty() {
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
    let rest = if index.recent.is_empty() {
        tr("All models")
    } else {
        tr("More models")
    };
    for (heading, entries) in [(tr("Recent"), &index.recent), (rest, &index.others)] {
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
            for (pos, &item_idx) in entries.iter().enumerate() {
                let model = &index.items[item_idx];
                // Collapsed rows have fixed height. Avoid building offscreen
                // icon buttons and widgets in provider catalogs of any size.
                let open = ui.make_persistent_id(("details", model.id.as_str()));
                let expanded = ui.data(|d| d.get_temp::<bool>(open).unwrap_or_default());
                let body_id = open.with("body");
                let body_mounted =
                    design::motion::Presence::is_mounted(ui.ctx(), body_id.with("presence"));
                if !expanded && !body_mounted {
                    let size = vec2(ui.available_width(), 72.);
                    let cell = Rect::from_min_size(ui.next_widget_position(), size);
                    if !ui.clip_rect().expand(150.).intersects(cell) {
                        ui.allocate_space(size);
                        continue;
                    }
                }
                let selected = active == Some(model.id.as_str());
                let data = edits.over(provider, &models[model.index]);
                let preview = matches!(mode, Mode::Preview(_)) || model.disabled_chat;
                let new = matches!(mode, Mode::Pick(Some(added)) if added.contains(&model.id));
                let title = if matches!(&mode, Mode::Preview(hidden) if hidden.contains(&model.id))
                {
                    format!("{} · {}", tr("Hidden"), model.title)
                } else if new {
                    format!("{} · {}", tr("New"), model.title)
                } else {
                    model.title.clone()
                };
                let edited;
                let summary = if matches!(data, std::borrow::Cow::Owned(_)) {
                    edited = details::summary(&data);
                    edited.as_str()
                } else if matches!(mode, Mode::Pick(None)) && !model.reported {
                    model.id.as_str()
                } else {
                    model.summary.as_str()
                };
                let row = preferences::Item {
                    title: &title,
                    detail: summary,
                    selected: Some(selected),
                };
                ui.push_id(model.id.as_str(), |ui| {
                    let edges = (pos == 0, pos + 1 == entries.len());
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
                            mark(ui, ink, &model.id, center);
                        })
                    };
                    let (response, (rect, button)) = ui
                        .horizontal(|ui| {
                            let width =
                                (ui.available_width() - 48. - ui.spacing().item_spacing.x).max(1.);
                            let response = ui
                                .allocate_ui(vec2(width, 72.), |ui| {
                                    ui.set_width(width);
                                    render(ui)
                                })
                                .inner;
                            (
                                response,
                                ui.allocate_exact_size(Vec2::splat(48.), Sense::click()),
                            )
                        })
                        .inner;
                    let clicked = response.clicked();
                    if clicked && !preview {
                        picked = Some(Choice::Pick(model.id.clone()));
                    }
                    {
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
                        design::motion::collapsible(ui, body_id, expanded, t.motion, |ui| {
                            if let Mode::Preview(hidden) = &mut mode {
                                let mut visible = !hidden.contains(&model.id);
                                if design::toggle(ui, t, &mut visible, tr("Show in model picker")) {
                                    if visible {
                                        hidden.remove(&model.id);
                                    } else {
                                        hidden.insert(model.id.clone());
                                    }
                                }
                            }
                            if let Some(patch) = details::show(ui, t, &data) {
                                picked = Some(Choice::Edit(model.id.clone(), patch));
                            }
                        });
                    }
                    response.on_hover_text(&model.id);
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

    #[test]
    fn catalog_invalidates_when_only_capability_details_change() {
        let row = json!({"id":"m"});
        let before = models_hash(std::slice::from_ref(&row));
        for (field, value) in [
            ("input_modalities", json!(["text", "audio"])),
            ("reasoning_levels", json!(["low", "high"])),
            ("reasoning_protocol", json!("gemini")),
            ("reasoning_field", json!("thinking")),
            ("reported", json!({"audio":false})),
            ("overrides", json!({"audio":true})),
            ("reasoning_configurable", json!(false)),
        ] {
            let mut changed = row.clone();
            changed[field] = value;
            assert_ne!(before, models_hash(&[changed]), "{field}");
        }
    }

    #[test]
    fn catalog_index_caches_across_frames_and_culls_even_below_100_models() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let t = Theme::new(Color32::BLUE, false, false);
        t.apply(&ctx);
        let models: Vec<Value> = (0..40)
            .map(|i| json!({"id": format!("org/model-{i:02}"), "label": format!("Model {i:02}")}))
            .collect();

        for step in 0..3 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360., 240.))),
                time: Some(step as f64 * 0.05),
                events: vec![Event::PointerMoved(pos2(40., 40. + step as f32))],
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ScrollArea::vertical().max_height(200.).show(ui, |ui| {
                        show(ui, t, &models, "", &["org/model-00"], Some("org/model-00"));
                    });
                });
            });
            // Even with 40 models (<= 100), off-screen rows past 150px overscan are culled!
            assert!(
                !out.shapes.iter().any(|s| matches!(
                    &s.shape,
                    Shape::Text(txt) if txt.galley.job.text == "Model 39"
                )),
                "offscreen row Model 39 should be viewport-culled even when len <= 100"
            );
        }

        let (base_builds, filter_builds) = ctx.data(|d| {
            let c = d
                .get_temp::<CatalogCache>(Id::new("kepik.catalog_index_cache"))
                .expect("catalog index cache");
            (c.base_builds, c.filter_builds)
        });
        assert_eq!(base_builds, 1);
        assert_eq!(filter_builds, 1);
    }
}

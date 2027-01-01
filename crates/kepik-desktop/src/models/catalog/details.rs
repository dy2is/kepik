//! Model metadata describes the upstream catalog. It never grants a transport
//! capability, chooses an adapter or changes the engine's context budget.
use super::*;

const LIMITS: [(&str, &str); 3] = [
    ("context_length", "Context window"),
    ("max_input_tokens", "Maximum input"),
    ("max_output_tokens", "Maximum output"),
];
pub(super) fn reported(model: &Value) -> bool {
    FLAGS
        .iter()
        .chain(LIMITS.iter())
        .any(|(key, _)| !model[*key].is_null())
        || ["input_modalities", "output_modalities", "chat"]
            .iter()
            .any(|key| !model[*key].is_null())
}

pub(super) fn summary(model: &Value) -> String {
    let mut parts = Vec::new();
    if model["chat"] == false {
        parts.push(tr("Not a text chat model").to_owned());
    }
    if model["manual"] == true {
        parts.push(tr("Manual ID").to_owned());
    }
    if let Some(size) = model["context_length"].as_u64() {
        parts.push(format!("{} {size}", tr("Context")));
    }
    for (field, label) in FLAGS {
        if model[field] == true {
            parts.push(tr(label).to_owned());
        }
    }
    if parts.is_empty() {
        parts.push(tr("Capabilities unknown").to_owned());
    }
    if let Some(id) = model["id"].as_str() {
        parts.push(id.into());
    }
    parts.join(" · ")
}

pub(super) fn matches(model: &Value, title: &str, id: &str, query: &str) -> bool {
    let mut text = format!("{title} {id}");
    for (key, label) in FLAGS {
        if model[key] == true {
            text.push_str(&format!(" {key} {}", tr(label)));
        }
    }
    if let Some(n) = model["context_length"].as_u64() {
        text.push_str(&format!(" {n}"));
    }
    let text = text.to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

fn modalities(values: &Value) -> String {
    let mut names = vec![];
    for value in values.as_array().into_iter().flatten() {
        names.push(match value.as_str() {
            Some("text") => tr("Text"),
            Some("image") => tr("Image"),
            Some("video") => tr("Video"),
            Some("audio") => tr("Audio"),
            Some("file") => tr("File"),
            Some("pdf") => "PDF",
            Some("embedding") => tr("Embedding"),
            Some("decision") => tr("Decision"),
            _ => tr("Other"),
        });
    }
    if names.is_empty() {
        tr("Unknown").to_owned()
    } else {
        names.join(", ")
    }
}

/// Returns what the person changed. `model` holds the values in use.
pub(in crate::models) fn show(
    ui: &mut Ui,
    t: Theme,
    model: &Value,
) -> Option<serde_json::Map<String, Value>> {
    let mut patch = None;
    panels::group(ui, t, |ui| {
        ui.add(
            Label::new(
                RichText::new(model["id"].as_str().unwrap_or_default())
                    .font(type_scale::title_medium()),
            )
            .wrap()
            .selectable(true),
        );
        if model["chat"] == false {
            panels::subtitle(ui, t, tr("Not a text chat model"));
        }
        ui.add_space(4.);
        patch = overrides::editor(ui, t, model);
        ui.add_space(12.);
        service_facts(ui, t, model);
    });
    patch
}

/// What the service says and nobody can change here. Silence is one line.
fn service_facts(ui: &mut Ui, t: Theme, model: &Value) {
    ui.label(
        RichText::new(tr("Formats and limits"))
            .font(type_scale::emphasized(type_scale::title_medium())),
    );
    for (field, caption) in LIMITS {
        if let Some(n) = model[field].as_u64() {
            line(ui, t, tr(caption), &format!("{n} {}", tr("tokens")));
        }
    }
    for (field, caption) in [
        ("input_modalities", "Input formats"),
        ("output_modalities", "Output formats"),
    ] {
        if model[field].as_array().is_some_and(|list| !list.is_empty()) {
            line(ui, t, tr(caption), &modalities(&model[field]));
        }
    }
    for (field, caption) in &FLAGS[6..] {
        if let Some(yes) = model[*field].as_bool() {
            line(ui, t, tr(caption), tr(if yes { "Yes" } else { "No" }));
        }
    }
    if LIMITS.iter().all(|(field, _)| !model[*field].is_u64()) {
        panels::subtitle(ui, t, tr("The service reports no limits for this model."));
    }
}

fn line(ui: &mut Ui, t: Theme, caption: &str, value: &str) {
    ui.columns(2, |cols| {
        cols[0].add(
            Label::new(
                RichText::new(caption)
                    .font(type_scale::body_medium())
                    .color(t.muted),
            )
            .wrap(),
        );
        cols[1].add(
            Label::new(
                RichText::new(value)
                    .font(type_scale::label_large())
                    .color(t.text),
            )
            .wrap(),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_details_distinguish_reported_formats_from_kepik_input() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let t = Theme::new(Color32::BLUE, false, false);
        let model = json!({"id":"fixture","input_modalities":["text","audio"],"vision":false});
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(560., 1600.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                show(ui, t, &model);
            });
        });
        let at = |text: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(line) if line.galley.text() == text => Some(line.pos.y),
                _ => None,
            })
        };
        let formats = format!("{}, {}", tr("Text"), tr("Audio"));
        let silent = "The service reports no limits for this model.";
        // What a person can change comes first. Unknown facts take one line.
        let switches = at(tr("What this model accepts")).unwrap();
        assert!(switches < at(&formats).unwrap() && switches < at(tr(silent)).unwrap());
        assert!(at(tr("No")).is_some());
        assert_eq!(at(tr("Unknown")), None);
        assert_eq!(at(tr("Context window")), None);
        assert_ne!(preferences::locale::french(silent), silent);
    }

    #[test]
    fn catalog_search_filters_on_advertised_features_only() {
        let row =
            json!({"id":"model","vision":true,"audio":true,"video":false,"context_length":98765});
        assert!(matches(&row, "Model", "model", "vision audio 98765"));
        assert!(!matches(&row, "Model", "model", "video"));
        assert!(!matches(&row, "Model", "model", "tools"));
        assert!(summary(&row).contains("98765"));
        assert_eq!(modalities(&Value::Null), tr("Unknown"));
    }
}

//! Model metadata describes the upstream catalog. It never grants a transport
//! capability, chooses an adapter or changes the engine's context budget.
use super::*;

const LIMITS: [(&str, &str); 3] = [
    ("context_length", "Context window"),
    ("max_input_tokens", "Maximum input"),
    ("max_output_tokens", "Maximum output"),
];
const FLAGS: [(&str, &str); 7] = [
    ("vision", "Vision"),
    ("video", "Video"),
    ("audio", "Audio"),
    ("tools", "Tools"),
    ("reasoning", "Reasoning"),
    ("streaming", "Streaming"),
    ("structured_output", "Structured output"),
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

pub(super) fn show(ui: &mut Ui, t: Theme, model: &Value) {
    panels::group(ui, t, |ui| {
        ui.add(
            Label::new(
                RichText::new(model["id"].as_str().unwrap_or_default())
                    .font(type_scale::title_medium()),
            )
            .wrap()
            .selectable(true),
        );
        panels::subtitle(
            ui,
            t,
            tr("Provider capabilities · Kepik sends text only here."),
        );
        if model["chat"] == false {
            panels::subtitle(ui, t, tr("Not a text chat model"));
        }
        for (field, caption) in LIMITS {
            let value = model[field].as_u64().map_or_else(
                || tr("Unknown").to_owned(),
                |n| format!("{n} {}", tr("tokens")),
            );
            line(ui, t, tr(caption), &value);
        }
        line(
            ui,
            t,
            tr("Input formats"),
            &modalities(&model["input_modalities"]),
        );
        line(
            ui,
            t,
            tr("Output formats"),
            &modalities(&model["output_modalities"]),
        );
        for (field, caption) in FLAGS {
            line(
                ui,
                t,
                tr(caption),
                match model[field].as_bool() {
                    Some(true) => tr("Yes"),
                    Some(false) => tr("No"),
                    None => tr("Unknown"),
                },
            );
        }
    });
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

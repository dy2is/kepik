//! Render a small, inert Markdown subset. Never fetch images, launch links,
//! execute code, or pass tool output through markup.
use super::{bold, copy, elide, Theme};
use egui::{
    text::LayoutJob, Align, FontId, Frame, Label, Layout, Margin, RichText, TextFormat, Ui,
};

pub(super) fn answer(ui: &mut Ui, t: Theme, text: &str) {
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let plain = line.trim_end();
        if let Some(language) = plain.trim_start().strip_prefix("```") {
            // An unclosed fence is normal while the response is streaming.
            let mut source = String::new();
            for next in lines.by_ref() {
                if next.trim() == "```" {
                    break;
                }
                source.push_str(next);
            }
            code(ui, t, language.trim(), &source);
        } else if plain.is_empty() {
            ui.add_space(8.);
        } else if let Some((title, size)) =
            [("# ", 25.), ("## ", 22.), ("### ", 19.), ("#### ", 17.)]
                .iter()
                .find_map(|(prefix, size)| plain.strip_prefix(prefix).map(|s| (s, *size)))
        {
            ui.add_space(5.);
            ui.add(
                Label::new(RichText::new(title).font(bold(size)).color(t.text))
                    .wrap()
                    .selectable(true),
            );
            ui.add_space(3.);
        } else if let Some(item) = plain
            .strip_prefix("- ")
            .or_else(|| plain.strip_prefix("* "))
        {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").color(t.primary).size(18.));
                ui.add(Label::new(inline(item, t)).wrap().selectable(true));
            });
        } else {
            ui.add(Label::new(inline(plain, t)).wrap().selectable(true));
        }
    }
}

fn inline(mut remaining: &str, t: Theme) -> LayoutJob {
    let mut job = LayoutJob::default();
    let regular = TextFormat {
        color: t.text,
        font_id: FontId::proportional(16.),
        line_height: Some(24.),
        ..Default::default()
    };
    while let Some(index) = remaining.find(['`', '*']) {
        job.append(&remaining[..index], 0., regular.clone());
        remaining = &remaining[index..];
        let (mark, style) = if remaining.starts_with('`') {
            (
                "`",
                TextFormat {
                    font_id: FontId::monospace(14.),
                    background: t.container,
                    ..regular.clone()
                },
            )
        } else if remaining.starts_with("**") {
            (
                "**",
                TextFormat {
                    font_id: bold(16.),
                    ..regular.clone()
                },
            )
        } else {
            job.append("*", 0., regular.clone());
            remaining = &remaining[1..];
            continue;
        };
        let rest = &remaining[mark.len()..];
        if let Some((inside, after)) = rest.split_once(mark) {
            job.append(inside, 0., style);
            remaining = after;
        } else {
            job.append(mark, 0., regular.clone());
            remaining = rest;
        }
    }
    job.append(remaining, 0., regular);
    job
}

fn code(ui: &mut Ui, t: Theme, language: &str, source: &str) {
    ui.add_space(6.);
    let width = (ui.available_width() - 32.).max(1.);
    Frame::new()
        .fill(t.container)
        .corner_radius(18)
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                let title = if language.is_empty() {
                    "Code"
                } else {
                    language
                };
                let title = elide(ui.painter(), title, bold(13.), (width - 124.).max(1.));
                ui.label(RichText::new(title).font(bold(13.)).color(t.muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    copy(ui, t, source)
                });
            });
            ui.add_space(4.);
            ui.add(
                Label::new(
                    RichText::new(source.strip_suffix('\n').unwrap_or(source))
                        .font(FontId::monospace(14.))
                        .line_height(Some(21.))
                        .color(t.text),
                )
                .wrap()
                .selectable(true),
            );
        });
    ui.add_space(6.);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_preserves_incomplete_stream_tokens_and_unicode() {
        let t = Theme::new(egui::Color32::BLUE, false, false);
        assert_eq!(
            inline("**Hello** `💡.rs` · 3*4", t).text,
            "Hello 💡.rs · 3*4"
        );
        assert_eq!(inline("Unclosed `one", t).text, "Unclosed `one");
        assert_eq!(inline("`**literal**`", t).text, "**literal**");
    }
}

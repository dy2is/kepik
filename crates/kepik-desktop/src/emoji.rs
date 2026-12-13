//! Color emoji in otherwise ordinary, selectable egui text. Only the paint
//! mesh uses a spacer. The editor, clipboard and accessibility see Unicode.
mod raster;

use egui::{text::LayoutJob, Align, Color32, FontId, Galley, Rect, TextureHandle, Ui};
use std::collections::HashMap;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

fn candidate(c: char) -> bool {
    matches!(c, '\u{1f000}'..='\u{1faff}'
        | '\u{2600}'..='\u{27bf}'
        | '\u{2300}'..='\u{23ff}'
        | '\u{2b00}'..='\u{2bff}'
        | '\u{fe0f}' | '\u{20e3}')
}

type Cache = HashMap<(String, u32), Option<TextureHandle>>;

fn texture(ui: &Ui, cluster: &str, size: f32) -> Option<TextureHandle> {
    if cluster.len() > 128 || cluster.contains('\u{fe0e}') || !cluster.contains(candidate) {
        return None;
    }
    let side = (size * ui.ctx().pixels_per_point() * 1.5)
        .ceil()
        .clamp(20., 96.) as u32;
    let key = (cluster.to_owned(), side);
    let id = egui::Id::new("kepik.emoji");
    if let Some(texture) =
        ui.data_mut(|d| d.get_temp_mut_or_default::<Cache>(id).get(&key).cloned())
    {
        return texture;
    }
    let texture = raster::image(cluster, side).map(|image| {
        ui.ctx()
            .load_texture("System emoji", image, egui::TextureOptions::LINEAR)
    });
    ui.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Cache>(id);
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(key, texture.clone());
    });
    texture
}

struct Stamp {
    rect: Rect,
    texture: TextureHandle,
}

fn layout(ui: &Ui, job: LayoutJob) -> (Arc<Galley>, Vec<Stamp>) {
    let plain = |job| (ui.fonts(|f| f.layout_job(job)), Vec::new());
    if !job.text.contains(candidate) {
        return plain(job);
    }
    let mut display = LayoutJob {
        wrap: job.wrap.clone(),
        first_row_min_height: job.first_row_min_height,
        break_on_newline: job.break_on_newline,
        halign: job.halign,
        justify: job.justify,
        round_output_to_gui: job.round_output_to_gui,
        ..Default::default()
    };
    let mut slots = Vec::new();
    let mut index = 0;
    for section in &job.sections {
        let text = &job.text[section.byte_range.clone()];
        let format = &section.format;
        let mut start = 0;
        let mut leading = section.leading_space;
        for (byte, cluster) in text.grapheme_indices(true) {
            let Some(texture) = texture(ui, cluster, format.font_id.size) else {
                continue;
            };
            let before = &text[start..byte];
            if !before.is_empty() {
                display.append(before, leading, format.clone());
                index += before.chars().count();
                leading = 0.;
            }
            slots.push((index, cluster, texture));
            let mut spacer = format.clone();
            spacer.color = Color32::TRANSPARENT;
            spacer.font_id = FontId::proportional(format.font_id.size);
            display.append("W", leading, spacer);
            index += 1;
            leading = 0.;
            start = byte + cluster.len();
        }
        let rest = &text[start..];
        if !rest.is_empty() || text.is_empty() {
            display.append(rest, leading, format.clone());
            index += rest.chars().count();
        }
    }
    if slots.is_empty() {
        return plain(job);
    }
    let mut galley = ui.fonts(|fonts| fonts.layout_job(display));
    let out = Arc::make_mut(&mut galley);
    let mut stamps = Vec::with_capacity(slots.len());
    let mut slots = slots.into_iter().peekable();
    let mut offset = 0;
    for placed in &mut out.rows {
        let end = offset + placed.glyphs.len();
        if slots.peek().is_some_and(|(i, ..)| *i < end) {
            let row = Arc::make_mut(&mut placed.row);
            let mut restored = Vec::with_capacity(row.glyphs.len());
            for (i, &glyph) in row.glyphs.iter().enumerate() {
                if let Some((_, cluster, texture)) = slots.next_if(|(at, ..)| *at == offset + i) {
                    let size = glyph.advance_width.min(row.size.y);
                    let center = placed.pos
                        + egui::vec2(glyph.pos.x + glyph.advance_width * 0.5, row.size.y * 0.5);
                    stamps.push(Stamp {
                        rect: Rect::from_center_size(center, egui::Vec2::splat(size)),
                        texture,
                    });
                    // Every scalar needs its own cursor index. Continuations
                    // have zero advance so a ZWJ sequence wraps as a unit.
                    let mut part = glyph;
                    for c in cluster.chars() {
                        part.chr = c;
                        restored.push(part);
                        part.pos.x += part.advance_width;
                        part.advance_width = 0.;
                    }
                } else {
                    restored.push(glyph);
                }
            }
            row.glyphs = restored;
        }
        offset = end + usize::from(placed.ends_with_newline);
    }
    out.job = Arc::new(job);
    (galley, stamps)
}

fn draw(painter: &egui::Painter, origin: egui::Pos2, stamps: Vec<Stamp>) {
    let uv = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.));
    for stamp in stamps {
        let rect = stamp.rect.translate(origin.to_vec2());
        if painter.clip_rect().intersects(rect) {
            painter.image(stamp.texture.id(), rect, uv, Color32::WHITE);
        }
    }
}

pub fn label(ui: &mut Ui, mut job: LayoutJob) -> egui::Response {
    job.wrap.max_width = ui.available_width();
    let align = job.halign;
    let (galley, stamps) = layout(ui, job);
    let size = galley.size();
    let response = ui.add(egui::Label::new(galley).selectable(true));
    let rect = ui.layout().align_size_within_rect(size, response.rect);
    let origin = match align {
        Align::Min => rect.left_top(),
        Align::Center => rect.center_top(),
        Align::Max => rect.right_top(),
    };
    draw(ui.painter(), origin, stamps);
    response
}

pub fn text_edit(
    ui: &mut Ui,
    draft: &mut String,
    configure: impl for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a>,
) -> egui::text_edit::TextEditOutput {
    raster::preload();
    let mut stamps = Vec::new();
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, width: f32| {
        let job = LayoutJob::simple(
            buf.as_str().to_owned(),
            FontId::proportional(17.),
            ui.visuals().text_color(),
            width,
        );
        let (galley, images) = layout(ui, job);
        stamps = images;
        galley
    };
    let out = configure(egui::TextEdit::multiline(draft))
        .layouter(&mut layouter)
        .show(ui);
    draw(&ui.painter_at(out.text_clip_rect), out.galley_pos, stamps);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(mut check: impl FnMut(&mut Ui)) {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| check(ui));
        });
    }

    #[test]
    fn plain_text_and_text_presentation_are_preserved() {
        panel(|ui| {
            let text = "0123 © ♻\u{fe0e} café";
            let job = LayoutJob::simple(text.to_owned(), FontId::default(), Color32::WHITE, 80.);
            let (galley, images) = layout(ui, job.clone());
            assert!(images.is_empty());
            assert_eq!(galley, ui.fonts(|f| f.layout_job(job)));
        });
    }

    #[test]
    #[ignore = "requires the Windows Segoe UI Emoji font"]
    fn renders_windows_color_emoji() {
        for symbol in ["🦔", "😁", "❤️", "👩🏿‍💻", "🏳️‍🌈", "👨‍👨‍👧‍👧", "1️⃣"]
        {
            let image = raster::image(symbol, 64).unwrap_or_else(|| panic!("missing {symbol}"));
            let colors: std::collections::HashSet<_> =
                image.pixels.iter().filter(|c| c.a() == 255).collect();
            assert!(colors.len() > 2, "{symbol}: {} colors", colors.len());
            assert_eq!(image.pixels[0], Color32::TRANSPARENT);
            println!("{symbol} has {} opaque colors", colors.len());
        }
        assert_ne!(raster::image("👩🏿‍💻", 64), raster::image("👩🏻‍💻", 64));
    }

    #[test]
    #[ignore = "requires the Windows Segoe UI Emoji font"]
    fn paints_one_image_per_cluster_in_each_widget() {
        let ctx = egui::Context::default();
        let mut draft = String::from("👩🏿‍💻");
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let job = LayoutJob::simple(
                    draft.clone(),
                    FontId::proportional(17.),
                    Color32::WHITE,
                    100.,
                );
                label(ui, job);
                text_edit(ui, &mut draft, |edit| edit);
            });
        });
        let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
        let mut areas = Vec::new();
        for p in primitives {
            if let egui::epaint::Primitive::Mesh(mesh) = p.primitive {
                if mesh.texture_id != egui::TextureId::default() {
                    assert_eq!(mesh.vertices.len(), 4);
                    areas.push((mesh.texture_id, mesh.calc_bounds()));
                }
            }
        }
        assert_eq!(areas.len(), 2);
        assert_eq!(areas[0].0, areas[1].0);
        assert!(areas[0].1.bottom() <= areas[1].1.top());
    }

    #[test]
    #[ignore = "requires the Windows Segoe UI Emoji font"]
    fn preserves_wrapping_selection_and_draft() {
        panel(|ui| {
            let text = "Here 🦔! 👩🏿‍💻\n❤️ there";
            let mut job = LayoutJob::simple(
                text.to_owned(),
                FontId::proportional(17.),
                Color32::WHITE,
                61.,
            );
            job.halign = Align::Max;
            job.sections[0].format.line_height = Some(27.);
            let (galley, images) = layout(ui, job);
            assert_eq!(images.len(), 3);
            assert!(galley.rows.len() > 2);
            assert_eq!(galley.job.halign, Align::Max);
            assert_eq!(galley.text(), text);
            assert_eq!(
                galley
                    .rows
                    .iter()
                    .map(|row| row.text() + if row.ends_with_newline { "\n" } else { "" })
                    .collect::<String>(),
                text
            );
            for stamp in images {
                assert!(galley.rect.contains(stamp.rect.center()));
            }
            let mut draft = text.to_owned();
            let output = text_edit(ui, &mut draft, |edit| edit.desired_width(86.).frame(false));
            assert_eq!(draft, text);
            assert_eq!(output.galley.text(), text);
            assert_eq!(output.galley.end().index, text.chars().count());
        });
    }
}

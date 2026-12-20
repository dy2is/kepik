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

const MAX_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Default)]
struct Cache {
    tick: u64,
    ppp_bits: Option<u32>,
    entries: HashMap<(String, u32), (u64, u32, Option<TextureHandle>)>,
}

impl Cache {
    fn sync_scale(&mut self, ppp_bits: u32) {
        if self.ppp_bits != Some(ppp_bits) {
            self.ppp_bits = Some(ppp_bits);
            self.entries
                .retain(|_, (_, entry_ppp, _)| *entry_ppp == ppp_bits);
        }
    }

    fn get(&mut self, key: &(String, u32)) -> Option<Option<TextureHandle>> {
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        self.tick = tick.wrapping_add(1);
        entry.0 = tick;
        Some(entry.2.clone())
    }

    fn insert(&mut self, key: (String, u32), ppp_bits: u32, value: Option<TextureHandle>) {
        self.sync_scale(ppp_bits);
        if self.entries.len() >= MAX_CACHE_ENTRIES && !self.entries.contains_key(&key) {
            if let Some(evict) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _, _))| *used)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&evict);
            }
        }
        let tick = self.tick;
        self.tick = tick.wrapping_add(1);
        self.entries.insert(key, (tick, ppp_bits, value));
    }
}

fn texture(ui: &Ui, cluster: &str, size: f32) -> Option<TextureHandle> {
    if cluster.len() > 128 || cluster.contains('\u{fe0e}') || !cluster.contains(candidate) {
        return None;
    }
    let ppp = ui.ctx().pixels_per_point();
    let ppp_bits = ppp.to_bits();
    let side = (size * ppp * 1.5).ceil().clamp(20., 96.) as u32;
    let key = (cluster.to_owned(), side);
    let id = egui::Id::new("kepik.emoji");
    if let Some(texture) = ui.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Cache>(id);
        cache.sync_scale(ppp_bits);
        cache.get(&key)
    }) {
        return texture;
    }
    let texture = raster::image(cluster, side).map(|image| {
        ui.ctx()
            .load_texture("System emoji", image, egui::TextureOptions::LINEAR)
    });
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Cache>(id)
            .insert(key, ppp_bits, texture.clone());
    });
    texture
}

struct Stamp {
    rect: Rect,
    texture: TextureHandle,
}

fn layout(ui: &Ui, job: LayoutJob) -> (Arc<Galley>, Vec<Stamp>) {
    layout_with(ui, job, native_layout)
}

fn native_layout(ui: &Ui, job: LayoutJob) -> Arc<Galley> {
    ui.fonts(|fonts| fonts.layout_job(job))
}

// A hard line break is a grapheme boundary after LF, including CRLF.
// Skip ordinary lines without segmenting every character in a long answer.
fn candidates(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split_inclusive('\n')
        .filter_map(move |line| {
            let at = offset;
            offset += line.len();
            (!line.is_ascii() && line.contains(candidate)).then_some((at, line))
        })
        .flat_map(|(at, line)| {
            line.grapheme_indices(true)
                .map(move |(i, cluster)| (at + i, cluster))
        })
}

fn layout_with(
    ui: &Ui,
    job: LayoutJob,
    layout: fn(&Ui, LayoutJob) -> Arc<Galley>,
) -> (Arc<Galley>, Vec<Stamp>) {
    let plain = |job| (layout(ui, job), Vec::new());
    if job.text.is_ascii() || !job.text.contains(candidate) {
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
        for (byte, cluster) in candidates(text) {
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
    let mut galley = layout(ui, display);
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

pub fn label(ui: &mut Ui, job: LayoutJob) -> egui::Response {
    label_with(ui, job, native_layout)
}

pub(crate) fn label_with(
    ui: &mut Ui,
    mut job: LayoutJob,
    layout: fn(&Ui, LayoutJob) -> Arc<Galley>,
) -> egui::Response {
    job.wrap.max_width = ui.available_width();
    let align = job.halign;
    let (galley, stamps) = layout_with(ui, job, layout);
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

fn draft_layout(ui: &Ui, draft: &str, width: f32) -> (Arc<Galley>, Vec<Stamp>) {
    layout(
        ui,
        LayoutJob::simple(
            draft.to_owned(),
            FontId::proportional(17.),
            ui.visuals().text_color(),
            width,
        ),
    )
}

pub(super) fn draft_height(ui: &Ui, draft: &str, width: f32) -> f32 {
    draft_layout(ui, draft, width).0.size().y
}

pub fn text_edit(
    ui: &mut Ui,
    draft: &mut String,
    configure: impl for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a>,
) -> egui::text_edit::TextEditOutput {
    let mut stamps = Vec::new();
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, width: f32| {
        let (galley, images) = draft_layout(ui, buf.as_str(), width);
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
    fn candidate_lines_keep_byte_offsets_and_complete_clusters() {
        let text = "plain\r\nété\nx 1\u{fe0f}\u{20e3}\n👩🏿‍💻\n\nwords\n❤️ final";
        let expected = text
            .grapheme_indices(true)
            .filter(|(_, s)| s.contains(candidate))
            .collect::<Vec<_>>();
        let actual = candidates(text)
            .filter(|(_, s)| s.contains(candidate))
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        assert_eq!(actual.len(), 3);
        assert_eq!(candidates("normal\ncafé\n界\n").count(), 0);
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
    fn plain_text_edit_never_loads_emoji_font_and_cache_evicts_lru_and_stale_dpi() {
        let ctx = egui::Context::default();
        let mut draft = String::from("Plain ASCII and café → text");
        let before = raster::system_face_calls();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                text_edit(ui, &mut draft, |e| e);
            });
        });
        assert_eq!(
            raster::system_face_calls(),
            before,
            "seguiemj.ttf must not be queried when no emoji candidate is present"
        );

        // Verify bounded LRU eviction and stale DPI scale eviction without drop-all clear.
        let mut cache = Cache::default();
        let ppp1 = 1.0_f32.to_bits();
        for i in 0..MAX_CACHE_ENTRIES + 10 {
            cache.insert((format!("e{i}"), 32), ppp1, None);
        }
        assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
        assert!(cache.get(&("e0".to_owned(), 32)).is_none());
        assert!(cache
            .get(&(format!("e{}", MAX_CACHE_ENTRIES + 9), 32))
            .is_some());

        let ppp2 = 1.5_f32.to_bits();
        cache.sync_scale(ppp2);
        assert!(cache.entries.is_empty());
        cache.insert(("x".to_owned(), 48), ppp2, None);
        assert_eq!(cache.entries.len(), 1);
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

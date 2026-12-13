//! Windows ships Segoe UI Emoji with flat COLR layers, including on versions
//! with additional COLRv1 gradients. Use those original layers on both hosts.
use rustybuzz::{
    ttf_parser::{cpal, GlyphId, OutlineBuilder, Tag},
    Face, UnicodeBuffer,
};
use std::sync::OnceLock;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

// Start the font read when the composer appears, before the first keystroke.
// On WSL the font lives on a separate filesystem. Failure to spawn merely
// defers the same OnceLock initialization to the first color glyph.
pub(super) fn preload() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("emoji-font".to_owned())
            .spawn(system_face);
    });
}

fn system_face() -> Option<&'static Face<'static>> {
    static DATA: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    static FACE: OnceLock<Option<Face<'static>>> = OnceLock::new();
    FACE.get_or_init(|| {
        let bytes = DATA.get_or_init(|| {
            #[cfg(windows)]
            let path = std::path::PathBuf::from(std::env::var_os("SystemRoot")?)
                .join("Fonts/seguiemj.ttf");
            #[cfg(not(windows))]
            let path = "/mnt/c/Windows/Fonts/seguiemj.ttf";
            std::fs::read(path).ok()
        });
        Face::from_slice(bytes.as_deref()?, 0)
    })
    .as_ref()
}

// COLR v0 (also present in v1) stores sorted 6-byte BaseGlyph records
// pointing to runs of 4-byte Layer records. ttf-parser's paint_color_glyph
// prefers v1 even when a v0 representation of the same symbol is available.
// https://learn.microsoft.com/en-us/typography/opentype/spec/colr
fn layers(colr: &[u8], glyph: u16) -> Option<&[[u8; 4]]> {
    let count = u16::from_be_bytes(colr.get(2..4)?.try_into().ok()?) as usize;
    let base = u32::from_be_bytes(colr.get(4..8)?.try_into().ok()?) as usize;
    let layers = u32::from_be_bytes(colr.get(8..12)?.try_into().ok()?) as usize;
    let records = colr.get(base..)?.as_chunks::<6>().0.get(..count)?;
    let index = records
        .binary_search_by_key(&glyph, |r| u16::from_be_bytes([r[0], r[1]]))
        .ok()?;
    let [_, _, a, b, c, d] = records[index];
    let start = u16::from_be_bytes([a, b]) as usize;
    let len = u16::from_be_bytes([c, d]) as usize;
    colr.get(layers..)?
        .as_chunks::<4>()
        .0
        .get(start..start + len)
}

#[derive(Default)]
struct Outline(PathBuilder);

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

pub(super) fn image(cluster: &str, side: u32) -> Option<egui::ColorImage> {
    let face = system_face()?;
    let colr = face.raw_face().table(Tag::from_bytes(b"COLR"))?;
    let palette = cpal::Table::parse(face.raw_face().table(Tag::from_bytes(b"CPAL"))?)?;
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(cluster);
    buffer.guess_segment_properties();
    let shaped = rustybuzz::shape(face, &[], buffer);
    let mut shapes = Vec::new();
    let mut cursor = 0.;
    let (mut left, mut top, mut right, mut bottom) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    // A family can consist of several positioned glyphs, including children
    // with zero advance. Keep the whole cluster together when wrapping.
    for (glyph, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        let x = cursor + pos.x_offset as f32;
        let y = pos.y_offset as f32;
        cursor += pos.x_advance as f32;
        let id = glyph.glyph_id as u16;
        if pos.x_advance == 0 && !face.is_color_glyph(GlyphId(id)) {
            continue;
        }
        for &[a, b, c, d] in layers(colr, id)? {
            let color = palette.get(0, u16::from_be_bytes([c, d]))?;
            let mut outline = Outline::default();
            face.outline_glyph(GlyphId(u16::from_be_bytes([a, b])), &mut outline)?;
            let path = outline
                .0
                .finish()?
                .transform(Transform::from_translate(x, y))?;
            let bbox = path.bounds();
            left = left.min(bbox.left());
            right = right.max(bbox.right());
            top = top.min(bbox.top());
            bottom = bottom.max(bbox.bottom());
            shapes.push((path, color));
        }
    }
    if shapes.is_empty() {
        return None;
    }
    let mut pixels = Pixmap::new(side, side)?;
    let scale = (side as f32 - 2.) / (right - left).max(bottom - top);
    let dx = (side as f32 - (right + left) * scale) * 0.5;
    let dy = (side as f32 + (bottom + top) * scale) * 0.5;
    let transform = Transform::from_row(scale, 0., 0., -scale, dx, dy);
    let mut paint = Paint::default();
    for (path, color) in shapes {
        paint.set_color_rgba8(color.red, color.green, color.blue, color.alpha);
        pixels.fill_path(&path, &paint, FillRule::Winding, transform, None);
    }
    Some(egui::ColorImage::from_rgba_premultiplied(
        [side as usize; 2],
        pixels.data(),
    ))
}

//! Attachment cards, cached image thumbnails and a preview dialog for local snapshots.
use crate::design::{
    control, elevation_shadow, elide, icon_button, icons as ic, shape, symbol, type_scale as ty,
    Interaction, Kind, Theme,
};
use crate::{imports, scope, tr};
use egui::{
    pos2, vec2, Align, Align2, ColorImage, Context, CornerRadius, CursorIcon, Direction, Frame, Id,
    Layout, Margin, Modal, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Ui, Vec2, WidgetInfo, WidgetType,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) const MAX_ATTACHMENTS: usize = 12;
const MAX_PREVIEW_CHARS: usize = 400;
const MAX_MODAL_TEXT_BYTES: usize = 32 * 1024;
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 12 * 1024 * 1024;
const MAX_IMAGES: usize = 6;
const MAX_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub relative_path: String,
    pub abs_path: PathBuf,
    pub media_type: String,
    pub size_bytes: u64,
    pub is_image: bool,
    pub text_preview: Option<String>,
}

impl Attachment {
    pub fn belongs_to(&self, root: Option<&Path>) -> bool {
        root.and_then(|path| safe_join(path, &self.relative_path))
            .is_some_and(|path| path == self.abs_path && imports::checked(&path).is_ok())
    }

    pub fn to_wire_json(&self) -> Value {
        let mut obj = json!({
            "name": self.name,
            "relative_path": self.relative_path,
            "media_type": self.media_type,
            "size_bytes": self.size_bytes,
            "is_image": self.is_image,
        });
        if let Some(preview) = &self.text_preview {
            obj["text_preview"] = json!(preview);
        }
        obj
    }
}

pub fn from_wire_json(project_root: Option<&Path>, val: &Value) -> Option<Attachment> {
    let obj = val.as_object()?;
    let relative_path = obj
        .get("relative_path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            Path::new(&relative_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&relative_path)
                .to_owned()
        });
    let abs_path = safe_join(project_root?, &relative_path)?;
    let (detected_mime, detected_image) = detect_mime(&name);
    let media_type = obj
        .get("media_type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(detected_mime)
        .to_owned();
    let is_image = obj
        .get("is_image")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            detected_image || (media_type.starts_with("image/") && media_type != "image/svg+xml")
        });
    let size_bytes = obj.get("size_bytes").and_then(Value::as_u64).unwrap_or(0);
    let text_preview = obj
        .get("text_preview")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(Attachment {
        id: relative_path.clone(),
        name,
        relative_path,
        abs_path,
        media_type,
        size_bytes,
        is_image,
        text_preview,
    })
}

pub fn from_imported_path(project_root: &Path, relative_path: String) -> Option<Attachment> {
    let abs_path = safe_join(project_root, &relative_path)?;
    let name = Path::new(&relative_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&relative_path)
        .to_owned();
    let id = uuid::Uuid::new_v4().simple().to_string();

    let (_, _held) = imports::checked(&abs_path).ok()?;
    let meta = fs::symlink_metadata(&abs_path).ok()?;
    if meta.is_dir() {
        return Some(Attachment {
            id,
            name,
            relative_path,
            abs_path: abs_path.clone(),
            media_type: "inode/directory".to_owned(),
            size_bytes: bounded_dir_size(&abs_path),
            is_image: false,
            text_preview: None,
        });
    }

    let size_bytes = meta.len();
    let (mut media_type, is_image) = detect_mime(&name);
    let text_preview = if !is_image && is_text_candidate(&name, media_type) {
        read_text_excerpt(&abs_path, MAX_PREVIEW_CHARS)
    } else {
        None
    };
    if media_type == "application/octet-stream" && text_preview.is_some() {
        media_type = "text/plain";
    }

    Some(Attachment {
        id,
        name,
        relative_path,
        abs_path,
        media_type: media_type.to_owned(),
        size_bytes,
        is_image,
        text_preview,
    })
}

pub fn validate_limits(items: &[Attachment]) -> Result<(), &'static str> {
    if items.len() > MAX_ATTACHMENTS {
        return Err(tr("Up to 12 attachments per message."));
    }
    if items.iter().filter(|a| a.is_image).count() > MAX_IMAGES {
        return Err(tr("Up to 6 images per message."));
    }
    if items
        .iter()
        .any(|a| a.is_image && a.size_bytes > MAX_IMAGE_BYTES)
    {
        return Err(tr("Each image must be 8 MiB or smaller."));
    }
    if items
        .iter()
        .any(|a| a.media_type != "inode/directory" && a.size_bytes > MAX_FILE_BYTES)
    {
        return Err(tr("Each file must be 12 MiB or smaller."));
    }
    Ok(())
}

// Desktop imports use a numbered slot. Mobile uploads live directly under the batch.
// Resolve no filesystem entries during replay. Recheck all ancestors at preview time.
fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut parts = rel.split('/');
    let batch = parts.next()?;
    let id = batch.strip_prefix("attachments-")?;
    if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let first = parts.next()?;
    let leaf = match parts.next() {
        Some(leaf) if first.parse::<usize>().is_ok_and(|n| n > 0) => leaf,
        None => first,
        _ => return None,
    };
    if parts.next().is_some()
        || leaf.is_empty()
        || matches!(leaf, "." | "..")
        || leaf.contains(['\\', ':'])
    {
        return None;
    }
    let mut path = root.to_path_buf();
    for component in rel.split('/') {
        path.push(component);
    }
    imports::validate(&path).ok()?;
    Some(path)
}

fn preview_file(path: &Path) -> Option<File> {
    let (real, _held) = imports::checked(path).ok()?;
    if imports::protected(&real, false) {
        return None;
    }
    let meta = fs::symlink_metadata(&real).ok()?;
    if !meta.is_file() {
        return None;
    }
    imports::open_plain_file(&real, &meta).ok()
}

fn bounded_dir_size(root: &Path) -> u64 {
    let mut total = 0_u64;
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0_usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 512 {
                return total;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn extension_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn detect_mime(name: &str) -> (&'static str, bool) {
    match extension_lower(name).as_str() {
        "png" => ("image/png", true),
        "jpg" | "jpeg" => ("image/jpeg", true),
        "webp" => ("image/webp", true),
        "gif" => ("image/gif", true),
        "svg" => ("image/svg+xml", false),
        "pdf" => ("application/pdf", false),
        "md" | "markdown" => ("text/markdown", false),
        "txt" | "log" | "env" | "gitignore" => ("text/plain", false),
        "csv" => ("text/csv", false),
        "json" | "jsonl" => ("application/json", false),
        "toml" => ("application/toml", false),
        "yaml" | "yml" => ("application/yaml", false),
        "xml" => ("application/xml", false),
        "html" | "htm" => ("text/html", false),
        "css" => ("text/css", false),
        "rs" => ("text/x-rust", false),
        "py" => ("text/x-python", false),
        "js" | "mjs" | "cjs" | "jsx" => ("text/javascript", false),
        "ts" | "tsx" => ("text/typescript", false),
        "kt" | "kts" => ("text/x-kotlin", false),
        "java" => ("text/x-java", false),
        "c" | "h" => ("text/x-c", false),
        "cpp" | "cc" | "cxx" | "hpp" => ("text/x-c++", false),
        "go" => ("text/x-go", false),
        "sh" | "bash" | "zsh" => ("text/x-shellscript", false),
        "ps1" => ("text/x-powershell", false),
        "sql" => ("application/sql", false),
        _ => ("application/octet-stream", false),
    }
}

fn is_text_candidate(name: &str, media_type: &str) -> bool {
    if media_type.starts_with("text/")
        || matches!(
            media_type,
            "application/json"
                | "application/toml"
                | "application/yaml"
                | "application/xml"
                | "application/sql"
                | "image/svg+xml"
        )
    {
        return true;
    }
    if media_type != "application/octet-stream" {
        return false;
    }
    !matches!(
        extension_lower(name).as_str(),
        "exe"
            | "dll"
            | "so"
            | "dylib"
            | "bin"
            | "zip"
            | "tar"
            | "gz"
            | "7z"
            | "rar"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "mp3"
            | "mp4"
            | "wav"
            | "avi"
            | "mov"
            | "mkv"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "ico"
            | "bmp"
            | "tiff"
    )
}

fn read_utf8_bounded(path: &Path, max_bytes: usize) -> Option<(String, bool)> {
    let file = preview_file(path)?;
    let mut buf = Vec::with_capacity(max_bytes.min(4096));
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    let hit_limit = buf.len() > max_bytes;
    if hit_limit {
        buf.truncate(max_bytes);
    }
    if buf.contains(&0) {
        return None;
    }
    let valid = match std::str::from_utf8(&buf) {
        Ok(s) => s,
        Err(err) => {
            if !hit_limit || err.error_len().is_some() {
                return None;
            }
            std::str::from_utf8(&buf[..err.valid_up_to()]).ok()?
        }
    };
    if valid
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return None;
    }
    Some((valid.replace("\r\n", "\n"), hit_limit))
}

fn read_text_excerpt(path: &Path, max_chars: usize) -> Option<String> {
    let (text, _) = read_utf8_bounded(path, max_chars * 4)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let excerpt: String = trimmed.chars().take(max_chars).collect();
    Some(excerpt)
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        let kb = b / KB;
        if kb >= 100.0 || (kb - kb.round()).abs() < 0.05 {
            format!("{:.0} KB", kb)
        } else {
            format!("{:.1} KB", kb)
        }
    } else if b < GB {
        let mb = b / MB;
        if mb >= 100.0 || (mb - mb.round()).abs() < 0.05 {
            format!("{:.0} MB", mb)
        } else {
            format!("{:.1} MB", mb)
        }
    } else {
        format!("{:.1} GB", b / GB)
    }
}

fn short_type_label(att: &Attachment) -> String {
    if att.media_type == "inode/directory" {
        return tr("Folder").to_uppercase();
    }
    let ext = extension_lower(&att.name);
    if !ext.is_empty() && ext.len() <= 5 {
        return ext.to_ascii_uppercase();
    }
    match att.media_type.as_str() {
        "application/pdf" => "PDF".to_owned(),
        "text/plain" => "TXT".to_owned(),
        "text/markdown" => "MD".to_owned(),
        "application/json" => "JSON".to_owned(),
        _ => "FILE".to_owned(),
    }
}

fn is_code_attachment(att: &Attachment) -> bool {
    matches!(
        extension_lower(&att.name).as_str(),
        "rs" | "py"
            | "js"
            | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "tsx"
            | "kt"
            | "kts"
            | "java"
            | "c"
            | "h"
            | "cpp"
            | "cc"
            | "cxx"
            | "hpp"
            | "go"
            | "sh"
            | "bash"
            | "zsh"
            | "ps1"
            | "sql"
            | "json"
            | "jsonl"
            | "toml"
            | "yaml"
            | "yml"
            | "xml"
            | "html"
            | "htm"
            | "css"
    )
}

fn attachment_glyph(att: &Attachment) -> &'static str {
    if att.is_image {
        ic::EYE
    } else if att.media_type == "inode/directory" {
        ic::FOLDER
    } else if is_code_attachment(att) {
        ic::TERMINAL
    } else {
        ic::DRAFT
    }
}

#[derive(Clone)]
enum CacheEntry {
    Loading,
    Loaded(TextureHandle, Vec2),
    Failed,
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<(PathBuf, bool), CacheEntry>,
    decoding: bool,
}

/// Lazily decodes and caches image textures by `(abs_path, full_size)`.
#[derive(Clone, Default)]
pub struct ThumbnailCache {
    inner: Arc<Mutex<CacheInner>>,
}

impl ThumbnailCache {
    // At most one decode is in flight per window. On completion the repaint lets
    // the next visible card start, without queueing work for scrolled-away rows.
    fn get(&self, ctx: &Context, abs_path: &Path, full_size: bool) -> CacheEntry {
        let key = (abs_path.to_path_buf(), full_size);
        let Ok(mut guard) = self.inner.lock() else {
            return CacheEntry::Failed;
        };
        if let Some(entry) = guard.entries.get(&key) {
            return entry.clone();
        }
        if guard.decoding {
            return CacheEntry::Loading;
        }
        guard.decoding = true;
        drop(guard);
        let inner = self.inner.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let entry = match decode_image_texture(&ctx, &key.0, full_size) {
                Some((tex, dims)) => CacheEntry::Loaded(tex, dims),
                None => CacheEntry::Failed,
            };
            if let Ok(mut cache) = inner.lock() {
                cache.decoding = false;
                if full_size {
                    cache.entries.retain(|(_, full), _| !full);
                }
                if cache.entries.len() >= MAX_CACHE_ENTRIES {
                    cache.entries.clear();
                }
                cache.entries.insert(key, entry);
            }
            ctx.request_repaint();
        });
        CacheEntry::Loading
    }
}

fn decode_image_texture(
    ctx: &Context,
    abs_path: &Path,
    full_size: bool,
) -> Option<(TextureHandle, Vec2)> {
    let file = preview_file(abs_path)?;
    if file.metadata().ok()?.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let max_dim = if full_size { 1280 } else { 192 };
    let img = if img.width() > max_dim || img.height() > max_dim {
        img.resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    if size[0] == 0 || size[1] == 0 {
        return None;
    }
    let color_image = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    let tex = ctx.load_texture(
        format!("attachment:{}:{}", abs_path.display(), full_size),
        color_image,
        TextureOptions::LINEAR,
    );
    Some((tex, vec2(size[0] as f32, size[1] as f32)))
}

fn cover_uv(tex_size: Vec2, target_size: Vec2) -> Rect {
    if tex_size.x <= 0. || tex_size.y <= 0. || target_size.x <= 0. || target_size.y <= 0. {
        return Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
    }
    let tex_ratio = tex_size.x / tex_size.y;
    let box_ratio = target_size.x / target_size.y;
    if tex_ratio > box_ratio {
        let w = box_ratio / tex_ratio;
        let x0 = (1. - w) * 0.5;
        Rect::from_min_max(pos2(x0, 0.), pos2(x0 + w, 1.))
    } else {
        let h = tex_ratio / box_ratio;
        let y0 = (1. - h) * 0.5;
        Rect::from_min_max(pos2(0., y0), pos2(1., y0 + h))
    }
}

fn paint_rounded_cover_image(
    ui: &Ui,
    rect: Rect,
    radius: CornerRadius,
    tex: &TextureHandle,
    tex_size: Vec2,
) {
    let uv = cover_uv(tex_size, rect.size());
    egui::Image::from_texture((tex.id(), rect.size()))
        .uv(uv)
        .corner_radius(radius)
        .paint_at(ui, rect);
}

#[derive(Default)]
pub struct ComposerStripAction {
    pub remove_index: Option<usize>,
    pub preview_index: Option<usize>,
}

pub fn render_composer_strip(
    ui: &mut Ui,
    t: Theme,
    attachments: &[Attachment],
    cache: &ThumbnailCache,
    can_remove: bool,
) -> ComposerStripAction {
    let mut action = ComposerStripAction::default();
    if attachments.is_empty() {
        return action;
    }

    ScrollArea::horizontal()
        .id_salt("composer-attachments-strip")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                ui.add_space(4.);
                for (idx, att) in attachments.iter().enumerate() {
                    ui.push_id(("composer-att", idx, &att.id), |ui| {
                        let card_size = if att.is_image {
                            vec2(64., 64.)
                        } else {
                            vec2(176., 64.)
                        };
                        let (card_rect, _) = ui.allocate_exact_size(card_size, Sense::hover());

                        let card_resp = ui
                            .interact(
                                card_rect,
                                ui.make_persistent_id(("att-card", idx)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(&att.name);
                        card_resp.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::Button, card_resp.enabled(), &att.name)
                        });

                        // egui resolves overlapping targets in favor of the last one.
                        let remove_rect = Rect::from_center_size(
                            card_rect.right_top() + vec2(-8., 8.),
                            Vec2::splat(24.),
                        );
                        let remove_resp = can_remove.then(|| {
                            let r = ui
                                .interact(
                                    remove_rect,
                                    ui.make_persistent_id(("att-remove", idx)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(tr("Remove attachment"));
                            r.widget_info(|| {
                                WidgetInfo::labeled(
                                    WidgetType::Button,
                                    r.enabled(),
                                    format!("{} · {}", tr("Remove attachment"), att.name),
                                )
                            });
                            r
                        });

                        let card_state = Interaction::sample(&card_resp, t);
                        if att.is_image {
                            let radius = CornerRadius::same(shape::MEDIUM);
                            if let CacheEntry::Loaded(tex, tex_size) =
                                cache.get(ui.ctx(), &att.abs_path, false)
                            {
                                paint_rounded_cover_image(ui, card_rect, radius, &tex, tex_size);
                            } else {
                                ui.painter().rect_filled(card_rect, radius, t.raised);
                                ui.painter().text(
                                    card_rect.center(),
                                    Align2::CENTER_CENTER,
                                    ic::EYE,
                                    symbol(22.),
                                    t.muted,
                                );
                            }
                            let border_color = if card_resp.hovered() {
                                t.primary
                            } else {
                                t.outline
                            };
                            ui.painter().rect_stroke(
                                card_rect,
                                radius,
                                Stroke::new(1.0_f32, border_color),
                                StrokeKind::Inside,
                            );
                            card_state.paint(ui.painter(), card_rect, radius, t.text, t.primary);
                        } else {
                            let radius = CornerRadius::same(14);
                            let p = ui.painter();
                            p.rect_filled(card_rect, radius, t.raised);
                            let border_color = if card_resp.hovered() {
                                t.primary
                            } else {
                                t.outline.gamma_multiply(0.5)
                            };
                            p.rect_stroke(
                                card_rect,
                                radius,
                                Stroke::new(1.0_f32, border_color),
                                StrokeKind::Inside,
                            );
                            card_state.paint(p, card_rect, radius, t.text, t.primary);

                            let badge = Rect::from_center_size(
                                pos2(card_rect.left() + 28., card_rect.center().y),
                                vec2(36., 36.),
                            );
                            p.rect_filled(badge, CornerRadius::same(10), t.primary_container);
                            p.text(
                                badge.center(),
                                Align2::CENTER_CENTER,
                                attachment_glyph(att),
                                symbol(18.),
                                t.on_primary_container,
                            );

                            let text_x = badge.right() + 10.;
                            let text_w = (card_rect.right() - text_x - 16.).max(12.);
                            let snippet = att
                                .text_preview
                                .as_deref()
                                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                                .filter(|s| !s.is_empty());

                            let name_font = ty::emphasized(ty::label_large());
                            let meta_font = ty::label_small();
                            let meta_text = if att.media_type == "inode/directory" {
                                short_type_label(att)
                            } else {
                                format!(
                                    "{} · {}",
                                    short_type_label(att),
                                    format_size(att.size_bytes)
                                )
                            };

                            let name_elided = elide(p, &att.name, name_font.clone(), text_w);
                            let meta_elided = elide(p, &meta_text, meta_font.clone(), text_w);

                            if let Some(snip) = snippet {
                                let snip_font = ty::code_small();
                                let snip_elided = elide(p, &snip, snip_font.clone(), text_w);
                                let top = card_rect.top() + 8.;
                                p.text(
                                    pos2(text_x, top + 7.),
                                    Align2::LEFT_CENTER,
                                    name_elided,
                                    name_font,
                                    t.text,
                                );
                                p.text(
                                    pos2(text_x, top + 24.),
                                    Align2::LEFT_CENTER,
                                    meta_elided,
                                    meta_font,
                                    t.muted,
                                );
                                p.text(
                                    pos2(text_x, top + 40.),
                                    Align2::LEFT_CENTER,
                                    snip_elided,
                                    snip_font,
                                    t.muted.gamma_multiply(0.85),
                                );
                            } else {
                                let cy = card_rect.center().y;
                                p.text(
                                    pos2(text_x, cy - 9.),
                                    Align2::LEFT_CENTER,
                                    name_elided,
                                    name_font,
                                    t.text,
                                );
                                p.text(
                                    pos2(text_x, cy + 9.),
                                    Align2::LEFT_CENTER,
                                    meta_elided,
                                    meta_font,
                                    t.muted,
                                );
                            }
                        }

                        if let Some(rem) = remove_resp {
                            let rem_state = Interaction::sample(&rem, t);
                            let rem_r = CornerRadius::same(12);
                            let p = ui.painter();
                            p.rect_filled(remove_rect, rem_r, t.inverse);
                            p.rect_stroke(
                                remove_rect,
                                rem_r,
                                Stroke::new(1.5_f32, t.paper),
                                StrokeKind::Outside,
                            );
                            rem_state.paint(p, remove_rect, rem_r, t.on_inverse, t.primary);
                            p.text(
                                remove_rect.center(),
                                Align2::CENTER_CENTER,
                                ic::X,
                                symbol(13.),
                                t.on_inverse,
                            );
                            if rem.clicked() {
                                action.remove_index = Some(idx);
                            } else if card_resp.clicked() && !rem.hovered() {
                                action.preview_index = Some(idx);
                            }
                        } else if card_resp.clicked() {
                            action.preview_index = Some(idx);
                        }
                    });
                }
                ui.add_space(6.);
            });
        });

    action
}

pub fn render_bubble_attachments(
    ui: &mut Ui,
    t: Theme,
    attachments: &[Attachment],
    cache: &ThumbnailCache,
) -> Option<Attachment> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8., 8.);
        for (idx, att) in attachments.iter().enumerate() {
            ui.push_id(("bubble-att", idx, &att.id), |ui| {
                if att.is_image {
                    let size = vec2(88., 88.);
                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                    let resp = resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(&att.name);
                    resp.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, resp.enabled(), &att.name)
                    });
                    let radius = CornerRadius::same(shape::MEDIUM);
                    if let CacheEntry::Loaded(tex, tex_size) =
                        cache.get(ui.ctx(), &att.abs_path, false)
                    {
                        paint_rounded_cover_image(ui, rect, radius, &tex, tex_size);
                    } else {
                        ui.painter().rect_filled(rect, radius, t.surface);
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            ic::EYE,
                            symbol(24.),
                            t.muted,
                        );
                    }
                    let stroke_color = if resp.hovered() {
                        t.on_accent
                    } else {
                        t.on_accent.gamma_multiply(0.28)
                    };
                    ui.painter().rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, stroke_color),
                        StrokeKind::Inside,
                    );
                    Interaction::sample(&resp, t).paint(
                        ui.painter(),
                        rect,
                        radius,
                        t.on_accent,
                        t.on_accent,
                    );
                    if resp.clicked() {
                        clicked = Some(att.clone());
                    }
                } else {
                    let max_w = ui.max_rect().width().clamp(124., 260.);
                    let label_font = ty::emphasized(ty::label_large());
                    let meta = if att.media_type == "inode/directory" {
                        short_type_label(att)
                    } else {
                        format!(
                            "{} · {}",
                            short_type_label(att),
                            format_size(att.size_bytes)
                        )
                    };
                    let name_w = ui
                        .painter()
                        .layout_no_wrap(att.name.clone(), label_font.clone(), t.text)
                        .size()
                        .x;
                    let meta_w = ui
                        .painter()
                        .layout_no_wrap(meta.clone(), ty::label_small(), t.muted)
                        .size()
                        .x;
                    let pill_w = (48. + name_w.max(meta_w) + 16.).clamp(124., max_w);
                    let (rect, resp) = ui.allocate_exact_size(vec2(pill_w, 44.), Sense::click());
                    let resp = resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(&att.name);
                    resp.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, resp.enabled(), &att.name)
                    });
                    let radius = CornerRadius::same(12);
                    let p = ui.painter();
                    p.rect_filled(rect, radius, t.surface);
                    p.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(
                            1.0_f32,
                            if resp.hovered() {
                                t.primary
                            } else {
                                t.outline.gamma_multiply(0.45)
                            },
                        ),
                        StrokeKind::Inside,
                    );
                    Interaction::sample(&resp, t).paint(p, rect, radius, t.text, t.primary);

                    let badge = Rect::from_center_size(
                        pos2(rect.left() + 22., rect.center().y),
                        vec2(28., 28.),
                    );
                    p.rect_filled(badge, CornerRadius::same(8), t.primary_container);
                    p.text(
                        badge.center(),
                        Align2::CENTER_CENTER,
                        attachment_glyph(att),
                        symbol(16.),
                        t.on_primary_container,
                    );
                    let text_x = badge.right() + 8.;
                    let text_w = (rect.right() - text_x - 10.).max(12.);
                    let name_elided = elide(p, &att.name, label_font.clone(), text_w);
                    let meta_elided = elide(p, &meta, ty::label_small(), text_w);
                    p.text(
                        pos2(text_x, rect.center().y - 7.),
                        Align2::LEFT_CENTER,
                        name_elided,
                        label_font,
                        t.text,
                    );
                    p.text(
                        pos2(text_x, rect.center().y + 8.),
                        Align2::LEFT_CENTER,
                        meta_elided,
                        ty::label_small(),
                        t.muted,
                    );
                    if resp.clicked() {
                        clicked = Some(att.clone());
                    }
                }
            });
        }
    });
    clicked
}

pub fn render_preview_modal(
    ctx: &Context,
    t: Theme,
    preview: &mut Option<Attachment>,
    cache: &ThumbnailCache,
) {
    let Some(att) = preview.clone() else {
        return;
    };

    let view = ctx.screen_rect();
    let content_size = vec2(
        (view.width() - 90.).clamp(260., 758.),
        (view.height() - 90.).clamp(220., 638.),
    );
    let frame = Frame::NONE
        .fill(t.container)
        .stroke(Stroke::new(1.0_f32, t.outline))
        .corner_radius(CornerRadius::same(24))
        .shadow(elevation_shadow(t, 3, 1.0))
        .inner_margin(Margin::same(20));
    let mut close = false;
    let modal = Modal::new(Id::new("attachment-preview-modal"))
        .backdrop_color(t.scrim.gamma_multiply(0.55))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_min_size(content_size);
            ui.set_max_size(content_size);

            // Header
            let copied_path_id = Id::new(("att-modal-copied-path", &att.id));
            let copied_text_id = Id::new(("att-modal-copied-text", &att.id));
            let now = ui.input(|i| i.time);
            let path_copied = ui
                .data(|d| d.get_temp::<f64>(copied_path_id))
                .is_some_and(|until| now < until);
            let text_copied = ui
                .data(|d| d.get_temp::<f64>(copied_text_id))
                .is_some_and(|until| now < until);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                let badge = ui.allocate_exact_size(vec2(38., 38.), Sense::hover()).0;
                ui.painter()
                    .rect_filled(badge, CornerRadius::same(10), t.primary_container);
                ui.painter().text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    attachment_glyph(&att),
                    symbol(20.),
                    t.on_primary_container,
                );

                let right_controls_w = 180.;
                let title_w = (ui.available_width() - right_controls_w).max(80.);
                ui.allocate_ui_with_layout(
                    vec2(title_w, 38.),
                    Layout::top_down(Align::Min),
                    |ui| {
                        let title = elide(
                            ui.painter(),
                            &att.name,
                            ty::emphasized(ty::title_medium()),
                            title_w,
                        );
                        ui.label(
                            RichText::new(title)
                                .font(ty::emphasized(ty::title_medium()))
                                .color(t.text),
                        );
                        let sub = if att.media_type == "inode/directory" {
                            format!("{} · {}", tr("Folder"), format_size(att.size_bytes))
                        } else {
                            format!(
                                "{} · {} · {}",
                                short_type_label(&att),
                                format_size(att.size_bytes),
                                att.media_type
                            )
                        };
                        let sub = elide(ui.painter(), &sub, ty::body_small(), title_w);
                        ui.label(RichText::new(sub).font(ty::body_small()).color(t.muted));
                    },
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, t, ic::X, tr("Close"), Kind::Plain, Vec2::splat(36.))
                        .clicked()
                    {
                        close = true;
                    }
                    let (copy_glyph, copy_label) = if path_copied {
                        (ic::CHECK, tr("Copied"))
                    } else {
                        (ic::COPY, tr("Copy path"))
                    };
                    let btn_w = ui
                        .painter()
                        .layout_no_wrap(
                            copy_label.to_owned(),
                            ty::emphasized(ty::label_large()),
                            t.text,
                        )
                        .size()
                        .x
                        + 42.;
                    if control(ui, t, copy_glyph, copy_label, Kind::Tonal, vec2(btn_w, 36.))
                        .clicked()
                    {
                        ctx.copy_text(scope::display_path(&att.abs_path));
                        ui.data_mut(|d| d.insert_temp(copied_path_id, now + 1.5));
                        ctx.request_repaint();
                    }
                });
            });

            ui.add_space(12.);
            ui.painter().hline(
                ui.available_rect_before_wrap().left()..=ui.available_rect_before_wrap().right(),
                ui.cursor().top(),
                Stroke::new(1.0_f32, t.outline.gamma_multiply(0.4)),
            );
            ui.add_space(12.);

            // Body
            if att.is_image {
                let avail = ui.available_size();
                let max_img_w = avail.x.clamp(64., 720.);
                let max_img_h = avail.y.clamp(64., 520.);
                match cache.get(ctx, &att.abs_path, true) {
                    CacheEntry::Loaded(tex, tex_size) => {
                        let scale = (max_img_w / tex_size.x)
                            .min(max_img_h / tex_size.y)
                            .min(1.0);
                        let fit = tex_size * scale;
                        ui.allocate_ui_with_layout(
                            avail,
                            Layout::centered_and_justified(Direction::TopDown),
                            |ui| {
                                let (img_rect, _) = ui.allocate_exact_size(fit, Sense::hover());
                                egui::Image::from_texture((tex.id(), fit))
                                    .corner_radius(CornerRadius::same(shape::MEDIUM))
                                    .paint_at(ui, img_rect);
                                ui.painter().rect_stroke(
                                    img_rect,
                                    CornerRadius::same(shape::MEDIUM),
                                    Stroke::new(1.0_f32, t.outline.gamma_multiply(0.45)),
                                    StrokeKind::Inside,
                                );
                            },
                        );
                    }
                    CacheEntry::Loading => {
                        crate::design::motion::waiting(ui, t, tr("Loading preview…"))
                    }
                    CacheEntry::Failed => {
                        render_metadata_card(ui, t, &att, Some(tr("Image preview unavailable.")))
                    }
                }
            } else {
                let cached_text = modal_text_cached(ctx, &att);
                if let Some((content, truncated)) = cached_text {
                    ui.horizontal(|ui| {
                        if truncated {
                            ui.label(
                                RichText::new("32 KB")
                                    .font(ty::label_small())
                                    .color(t.muted),
                            );
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (glyph, label) = if text_copied {
                                (ic::CHECK, tr("Copied"))
                            } else {
                                (ic::COPY, tr("Copy"))
                            };
                            if control(ui, t, glyph, label, Kind::Soft, vec2(96., 32.)).clicked() {
                                ctx.copy_text(content.clone());
                                ui.data_mut(|d| d.insert_temp(copied_text_id, now + 1.5));
                                ctx.request_repaint();
                            }
                        });
                    });
                    ui.add_space(6.);
                    Frame::NONE
                        .fill(t.paper)
                        .stroke(Stroke::new(1.0_f32, t.outline.gamma_multiply(0.45)))
                        .corner_radius(CornerRadius::same(shape::MEDIUM))
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            let body_h = ui.available_height().max(80.);
                            ui.set_min_width(ui.available_width());
                            ScrollArea::vertical()
                                .id_salt(("att-modal-text", &att.id))
                                .max_height(body_h)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&content)
                                                .font(ty::code_small())
                                                .color(t.text),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                });
                        });
                } else {
                    render_metadata_card(
                        ui,
                        t,
                        &att,
                        (att.media_type != "inode/directory")
                            .then(|| tr("Binary or non-text file")),
                    );
                }
            }
        });

    if close || modal.should_close() {
        *preview = None;
    }
}

fn modal_text_cached(ctx: &Context, att: &Attachment) -> Option<(String, bool)> {
    let key = Id::new(("att-modal-text-cache", &att.abs_path));
    if let Some(cached) = ctx.data(|d| d.get_temp::<Option<(String, bool)>>(key)) {
        return cached;
    }
    let loaded = if is_text_candidate(&att.name, &att.media_type) {
        read_utf8_bounded(&att.abs_path, MAX_MODAL_TEXT_BYTES)
            .or_else(|| att.text_preview.as_ref().map(|s| (s.clone(), false)))
    } else {
        att.text_preview.as_ref().map(|s| (s.clone(), false))
    };
    ctx.data_mut(|d| d.insert_temp(key, loaded.clone()));
    loaded
}

fn render_metadata_card(ui: &mut Ui, t: Theme, att: &Attachment, note: Option<&str>) {
    ui.vertical_centered(|ui| {
        ui.add_space(24.);
        Frame::NONE
            .fill(t.raised)
            .stroke(Stroke::new(1.0_f32, t.outline.gamma_multiply(0.45)))
            .corner_radius(CornerRadius::same(shape::LARGE))
            .inner_margin(Margin::symmetric(24, 20))
            .show(ui, |ui| {
                ui.set_max_width(480.);
                ui.vertical_centered(|ui| {
                    let badge = ui.allocate_exact_size(vec2(52., 52.), Sense::hover()).0;
                    ui.painter()
                        .rect_filled(badge, CornerRadius::same(14), t.primary_container);
                    ui.painter().text(
                        badge.center(),
                        Align2::CENTER_CENTER,
                        attachment_glyph(att),
                        symbol(26.),
                        t.on_primary_container,
                    );
                    ui.add_space(10.);
                    ui.label(
                        RichText::new(&att.name)
                            .font(ty::emphasized(ty::title_medium()))
                            .color(t.text),
                    );
                    ui.add_space(4.);
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {}",
                            short_type_label(att),
                            format_size(att.size_bytes),
                            att.media_type
                        ))
                        .font(ty::body_medium())
                        .color(t.muted),
                    );
                    if let Some(note) = note {
                        ui.add_space(6.);
                        ui.label(RichText::new(note).font(ty::body_small()).color(t.muted));
                    }
                    ui.add_space(10.);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&att.relative_path)
                                .font(ty::code_small())
                                .color(t.muted),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_paths_detect_mime_text_preview_and_wire_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("attachments-abc/1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .unwrap();
        fs::write(dir.join("shot.png"), [0x89, b'P', b'N', b'G', 0, 1, 2]).unwrap();
        fs::write(dir.join("doc.pdf"), b"%PDF-1.7\x00binary").unwrap();

        let rs = from_imported_path(root.path(), "attachments-abc/1/main.rs".into()).unwrap();
        assert!(!rs.is_image);
        assert_eq!(rs.media_type, "text/x-rust");
        assert!(rs.text_preview.as_deref().unwrap().contains("fn main()"));

        let png = from_imported_path(root.path(), "attachments-abc/1/shot.png".into()).unwrap();
        assert!(png.is_image);
        assert_eq!(png.media_type, "image/png");
        assert!(png.text_preview.is_none());

        let pdf = from_imported_path(root.path(), "attachments-abc/1/doc.pdf".into()).unwrap();
        assert!(!pdf.is_image);
        assert_eq!(pdf.media_type, "application/pdf");
        assert!(pdf.text_preview.is_none());

        let wire = rs.to_wire_json();
        let back = from_wire_json(Some(root.path()), &wire).unwrap();
        assert_eq!(back.name, "main.rs");
        assert_eq!(back.relative_path, "attachments-abc/1/main.rs");
        assert_eq!(back.abs_path, dir.join("main.rs"));
        assert_eq!(back.media_type, "text/x-rust");
        assert_eq!(back.size_bytes, rs.size_bytes);
        assert!(!back.is_image);
        assert_eq!(back.text_preview, rs.text_preview);
    }

    #[test]
    fn attachment_paths_require_a_workspace_and_an_imported_file() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let wire = json!({"relative_path":"attachments-abc/notes.txt"});
        assert!(from_wire_json(None, &wire).is_none());
        for path in [
            "../notes.txt",
            "notes.txt",
            "/tmp/file",
            "attachments-abc/../file",
            "attachments-abc/1/../../file",
            "attachments-abc/1/.kepik",
            "attachments-abc/1/a:b",
        ] {
            assert!(
                from_wire_json(Some(root.path()), &json!({"relative_path":path})).is_none(),
                "{path}"
            );
        }
        let att = from_wire_json(Some(root.path()), &wire).unwrap();
        fs::create_dir(root.path().join("attachments-abc")).unwrap();
        fs::write(&att.abs_path, "original").unwrap();
        assert!(att.belongs_to(Some(root.path())));
        assert!(!att.belongs_to(Some(other.path())));
        assert!(!att.belongs_to(None));
        #[cfg(unix)]
        {
            fs::remove_file(&att.abs_path).unwrap();
            let outside = other.path().join("private.txt");
            fs::write(&outside, "outside").unwrap();
            std::os::unix::fs::symlink(outside, &att.abs_path).unwrap();
            assert!(!att.belongs_to(Some(root.path())));
            assert!(read_utf8_bounded(&att.abs_path, 64).is_none());
        }
    }

    #[test]
    fn attachment_decodes_image_and_bounds_utf8_preview() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("shot.png");
        image::RgbImage::new(400, 200).save(&path).unwrap();
        let ctx = Context::default();
        let (_, dims) = decode_image_texture(&ctx, &path, false).unwrap();
        assert_eq!(dims, vec2(192., 96.));
        let (_, dims) = decode_image_texture(&ctx, &path, true).unwrap();
        assert_eq!(dims, vec2(400., 200.));
        let txt = root.path().join("note.txt");
        fs::write(&txt, "abcé!").unwrap();
        assert_eq!(read_utf8_bounded(&txt, 4), Some(("abc".into(), true)));
        fs::write(&txt, b"ab\xffcde").unwrap();
        assert!(read_utf8_bounded(&txt, 4).is_none());
    }

    #[test]
    fn attachment_remove_badge_never_opens_the_preview() {
        let root = tempfile::tempdir().unwrap();
        let att = from_wire_json(
            Some(root.path()),
            &json!({"relative_path":"attachments-abc/note.txt"}),
        )
        .unwrap();
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let t = Theme::new(egui::Color32::from_rgb(112, 76, 185), false, false);
        let cache = ThumbnailCache::default();
        let frame = |events: Vec<egui::Event>| {
            let mut action = ComposerStripAction::default();
            let output = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action =
                            render_composer_strip(ui, t, std::slice::from_ref(&att), &cache, true);
                    });
                },
            );
            (output, action)
        };
        let (output, _) = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(txt) if txt.galley.job.text == ic::X => {
                    Some(txt.pos + txt.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("visible removal button");
        let click = |pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(vec![button(false)]).1
        };
        let remove = click(pos);
        assert_eq!(remove.remove_index, Some(0));
        assert_eq!(remove.preview_index, None);
        let preview = click(pos + vec2(-60., 22.));
        assert_eq!(preview.remove_index, None);
        assert_eq!(preview.preview_index, Some(0));
    }

    #[test]
    fn composer_strip_bubble_and_modal_render_without_panics() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("attachments-def/1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notes.md"), "# Heading\nSome markdown content").unwrap();
        let att = from_imported_path(root.path(), "attachments-def/1/notes.md".into()).unwrap();
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let t = Theme::new(egui::Color32::from_rgb(112, 76, 185), false, false);
        let cache = ThumbnailCache::default();
        let mut preview = Some(att.clone());

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_composer_strip(ui, t, std::slice::from_ref(&att), &cache, true);
                ui.set_max_width(110.);
                let _ = render_bubble_attachments(ui, t, &[att.clone(), att.clone()], &cache);
            });
            render_preview_modal(ctx, t, &mut preview, &cache);
        });
    }
}

//! Attachment cards, cached image thumbnails and a preview dialog for local snapshots.
use crate::design::{
    control, elevation_shadow, elide, icon_button, icons as ic, shape, symbol, type_scale as ty,
    Interaction, Kind, Theme,
};
use crate::{imports, scope, tr};
use egui::{
    pos2, vec2, Align, Align2, Color32, ColorImage, Context, CornerRadius, CursorIcon, Direction,
    Frame, Id, Layout, Margin, Mesh, Modal, Painter, Rect, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, WidgetType,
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
pub(crate) const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const MAX_FILE_BYTES: u64 = 12 * 1024 * 1024;
pub(crate) const MAX_IMAGES: usize = 6;
const MAX_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub relative_path: String,
    pub abs_path: Option<PathBuf>,
    pub media_type: String,
    pub size_bytes: u64,
    pub is_image: bool,
    pub text_preview: Option<String>,
}

impl Attachment {
    pub fn belongs_to(&self, root: Option<&Path>) -> bool {
        let Some(abs_path) = self.abs_path.as_deref() else {
            return false;
        };
        root.and_then(|path| safe_join(path, &self.relative_path))
            .is_some_and(|path| path == abs_path && imports::checked(&path).is_ok())
    }

    pub fn local_exists(&self) -> bool {
        self.abs_path.as_deref().is_some_and(Path::exists)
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

pub fn validate_attachment_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.contains(['\\', ':']) || rel.chars().any(char::is_control) {
        return false;
    }
    let mut parts = rel.split('/');
    let Some(batch) = parts.next() else {
        return false;
    };
    let Some(id) = batch.strip_prefix("attachments-") else {
        return false;
    };
    if !matches!(id.len(), 10 | 32) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Some(first) = parts.next() else {
        return false;
    };
    let leaf = match parts.next() {
        Some(leaf)
            if first.bytes().all(|b| b.is_ascii_digit())
                && !first.starts_with('0')
                && first
                    .parse::<usize>()
                    .is_ok_and(|n| (1..=MAX_ATTACHMENTS).contains(&n)) =>
        {
            leaf
        }
        None => first,
        _ => return false,
    };
    if parts.next().is_some() || leaf.is_empty() {
        return false;
    }
    let key = leaf.trim_end_matches(['.', ' ']);
    if key.is_empty()
        || matches!(key, "." | "..")
        || key.eq_ignore_ascii_case(".kepik")
        || key.eq_ignore_ascii_case(".kern")
    {
        return false;
    }
    true
}

pub fn from_wire_json(project_root: Option<&Path>, val: &Value) -> Option<Attachment> {
    let obj = val.as_object()?;
    let relative_path = obj
        .get("relative_path")
        .and_then(Value::as_str)
        .filter(|s| validate_attachment_rel_path(s))?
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
    let abs_path = project_root.and_then(|root| safe_join(root, &relative_path));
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
        let size_bytes = bounded_dir_size(&abs_path);
        return Some(Attachment {
            id,
            name,
            relative_path,
            abs_path: Some(abs_path),
            media_type: "inode/directory".to_owned(),
            size_bytes,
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
        abs_path: Some(abs_path),
        media_type: media_type.to_owned(),
        size_bytes,
        is_image,
        text_preview,
    })
}

pub(crate) fn precheck_import_paths(
    existing: &[Attachment],
    paths: &[PathBuf],
) -> Result<(), &'static str> {
    if existing.len().saturating_add(paths.len()) > MAX_ATTACHMENTS {
        return Err(tr("Up to 12 attachments per message."));
    }
    let mut images = existing.iter().filter(|a| a.is_image).count();
    let mut image_too_large = false;
    let mut file_too_large = false;
    for path in paths {
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let is_image = path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| detect_mime(name).1);
        if is_image {
            images += 1;
            if meta.len() > MAX_IMAGE_BYTES {
                image_too_large = true;
            }
        }
        if meta.len() > MAX_FILE_BYTES {
            file_too_large = true;
        }
    }
    if images > MAX_IMAGES {
        return Err(tr("Up to 6 images per message."));
    }
    if image_too_large {
        return Err(tr("Each image must be 8 MiB or smaller."));
    }
    if file_too_large {
        return Err(tr("Each file must be 12 MiB or smaller."));
    }
    Ok(())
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
pub(crate) fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    if !validate_attachment_rel_path(rel) {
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
        "mp3" => ("audio/mpeg", false),
        "wav" => ("audio/wav", false),
        "m4a" => ("audio/mp4", false),
        "aac" => ("audio/aac", false),
        "flac" => ("audio/flac", false),
        "ogg" | "oga" | "opus" => ("audio/ogg", false),
        "weba" => ("audio/webm", false),
        "aif" | "aiff" => ("audio/aiff", false),
        "pcm16" => ("audio/pcm16", false),
        "pcm24" => ("audio/pcm24", false),
        "mp4" | "m4v" => ("video/mp4", false),
        "mov" => ("video/quicktime", false),
        "webm" => ("video/webm", false),
        "mkv" => ("video/x-matroska", false),
        "avi" => ("video/x-msvideo", false),
        "mpg" | "mpeg" => ("video/mpeg", false),
        "ogv" => ("video/ogg", false),
        "3gp" => ("video/3gpp", false),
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

fn format_size_for(bytes: u64, french: bool) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let (u_b, u_kb, u_mb, u_gb) = if french {
        ("o", "Ko", "Mo", "Go")
    } else {
        ("B", "KB", "MB", "GB")
    };
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} {u_b}")
    } else if b < MB {
        let kb = b / KB;
        if kb >= 100.0 || (kb - kb.round()).abs() < 0.05 {
            format!("{kb:.0} {u_kb}")
        } else {
            format!("{kb:.1} {u_kb}")
        }
    } else if b < GB {
        let mb = b / MB;
        if mb >= 100.0 || (mb - mb.round()).abs() < 0.05 {
            format!("{mb:.0} {u_mb}")
        } else {
            format!("{mb:.1} {u_mb}")
        }
    } else {
        format!("{:.1} {u_gb}", b / GB)
    }
}

pub fn format_size(bytes: u64) -> String {
    format_size_for(bytes, crate::preferences::locale::is_french())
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
        _ => tr("File").to_uppercase(),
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

/// The kind of input this attachment is for a model. A text file or a folder
/// is none: the message already carries an excerpt or a path.
fn input_kind(att: &Attachment) -> Option<&'static str> {
    if att.is_image {
        Some("vision")
    } else if att.media_type.starts_with("audio/") {
        Some("audio")
    } else if att.media_type.starts_with("video/") {
        Some("video")
    } else if att.media_type == "inode/directory"
        || att.text_preview.is_some()
        || is_text_candidate(&att.name, &att.media_type)
    {
        None
    } else {
        Some("file")
    }
}

/// What to say about the attached images before they are sent, and whether the
/// daemon will refuse them. `inputs` comes from the daemon, which may say
/// nothing.
pub fn image_notice(inputs: &Value, attachments: &[Attachment]) -> Option<(&'static str, bool)> {
    let vision = &inputs["vision"];
    if !attachments.iter().any(|a| a.is_image) {
        None
    } else if vision["value"] == false && vision["source"] == "person" {
        Some((
            tr("You said this model cannot read images, so they will be refused."),
            true,
        ))
    } else if vision["sendable"] == false {
        Some((tr("This connection cannot send images."), true))
    } else if vision["value"] == false {
        Some((tr("The service says this model cannot read images."), false))
    } else {
        None
    }
}

/// The content of other media is only sent when the model is known to take it.
fn name_only(inputs: &Value, att: &Attachment) -> bool {
    input_kind(att).is_some_and(|kind| {
        let input = &inputs[kind];
        kind != "vision"
            && input.is_object()
            && (kind == "file" && att.media_type != "application/pdf"
                || !(input["value"] == true && input["sendable"] == true))
    })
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
pub enum PreviewRemoteState {
    Loading,
    Image(TextureHandle, Vec2),
    Text { content: String, truncated: bool },
    Unavailable,
}

pub struct RemotePreview {
    request_id: Option<u64>,
    session_id: String,
    relative_path: String,
    state: Arc<Mutex<PreviewRemoteState>>,
}

struct RemoteDecodeGuard {
    state: Arc<Mutex<PreviewRemoteState>>,
    ctx: Context,
    finished: bool,
}

impl Drop for RemoteDecodeGuard {
    fn drop(&mut self) {
        if !self.finished {
            let mut slot = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = PreviewRemoteState::Unavailable;
            drop(slot);
            self.ctx.request_repaint();
        }
    }
}

impl RemotePreview {
    pub fn loading(request_id: u64, session_id: String, relative_path: String) -> Self {
        Self {
            request_id: Some(request_id),
            session_id,
            relative_path,
            state: Arc::new(Mutex::new(PreviewRemoteState::Loading)),
        }
    }

    pub fn unavailable(session_id: String, relative_path: String) -> Self {
        Self {
            request_id: None,
            session_id,
            relative_path,
            state: Arc::new(Mutex::new(PreviewRemoteState::Unavailable)),
        }
    }

    pub fn matches(&self, request_id: u64, session_id: &str, relative_path: &str) -> bool {
        self.request_id == Some(request_id)
            && self.session_id == session_id
            && self.relative_path == relative_path
    }

    pub fn cancel_pending(&mut self) {
        if self.request_id.take().is_some() {
            let mut slot = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(*slot, PreviewRemoteState::Loading) {
                *slot = PreviewRemoteState::Unavailable;
            }
        }
    }

    pub fn settle(&mut self, ctx: &Context, att: &Attachment, result: Result<Value, String>) {
        self.request_id = None;
        let Ok(value) = result else {
            self.set_state(PreviewRemoteState::Unavailable);
            ctx.request_repaint();
            return;
        };
        if att.is_image {
            let Some(b64) = value["data_base64"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            else {
                self.set_state(PreviewRemoteState::Unavailable);
                ctx.request_repaint();
                return;
            };
            let state = self.state.clone();
            let ctx = ctx.clone();
            let tex_name = format!("attachment-remote:{}", att.relative_path);
            std::thread::spawn(move || {
                let mut guard = RemoteDecodeGuard {
                    state,
                    ctx,
                    finished: false,
                };
                let next = decode_base64_bounded(&b64, MAX_IMAGE_BYTES as usize)
                    .and_then(|bytes| decode_image_bytes(&guard.ctx, tex_name, bytes, true))
                    .map_or(PreviewRemoteState::Unavailable, |(tex, dims)| {
                        PreviewRemoteState::Image(tex, dims)
                    });
                let mut slot = guard
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *slot = next;
                drop(slot);
                guard.finished = true;
                guard.ctx.request_repaint();
            });
            return;
        }
        if let Some(text) = value["text_preview"].as_str().filter(|s| !s.is_empty()) {
            let size_bytes = value["size_bytes"].as_u64().unwrap_or(att.size_bytes);
            let truncated = size_bytes > MAX_MODAL_TEXT_BYTES as u64;
            self.set_state(PreviewRemoteState::Text {
                content: text.replace("\r\n", "\n"),
                truncated,
            });
        } else {
            self.set_state(PreviewRemoteState::Unavailable);
        }
        ctx.request_repaint();
    }

    pub fn state(&self) -> PreviewRemoteState {
        self.state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or(PreviewRemoteState::Unavailable)
    }

    fn set_state(&self, next: PreviewRemoteState) {
        let mut slot = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = next;
    }
}

fn decode_base64_bounded(input: &str, max_bytes: usize) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let decoded_len = (bytes.len() / 4).checked_mul(3)?.checked_sub(pad)?;
    if decoded_len > max_bytes {
        return None;
    }
    let mut out = Vec::with_capacity(decoded_len);
    let (chunks, remainder) = bytes.as_chunks::<4>();
    if !remainder.is_empty() {
        return None;
    }
    let total_chunks = chunks.len();
    for (idx, chunk) in chunks.iter().enumerate() {
        let last = idx + 1 == total_chunks;
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        if last && chunk[2] == b'=' && chunk[3] == b'=' {
            if b & 0x0f != 0 {
                return None;
            }
            out.push((a << 2) | (b >> 4));
        } else if last && chunk[3] == b'=' {
            let c = val(chunk[2])?;
            if c & 0x03 != 0 {
                return None;
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        } else {
            let c = val(chunk[2])?;
            let d = val(chunk[3])?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
    }
    Some(out)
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

struct DecodeGuard {
    inner: Arc<Mutex<CacheInner>>,
    key: (PathBuf, bool),
    ctx: Context,
    finished: bool,
}

impl Drop for DecodeGuard {
    fn drop(&mut self) {
        if !self.finished {
            let mut cache = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.decoding = false;
            cache.entries.insert(self.key.clone(), CacheEntry::Failed);
            drop(cache);
            self.ctx.request_repaint();
        }
    }
}

/// Lazily decodes and caches image textures by `(abs_path, full_size)`.
#[derive(Clone, Default)]
pub struct ThumbnailCache {
    inner: Arc<Mutex<CacheInner>>,
}

impl ThumbnailCache {
    pub fn clear_full_size(&self) {
        if let Ok(mut cache) = self.inner.lock() {
            cache.entries.retain(|(_, full), _| !full);
        }
    }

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
            let mut decode_guard = DecodeGuard {
                inner,
                key,
                ctx,
                finished: false,
            };
            let entry =
                match decode_image_texture(&decode_guard.ctx, &decode_guard.key.0, full_size) {
                    Some((tex, dims)) => CacheEntry::Loaded(tex, dims),
                    None => CacheEntry::Failed,
                };
            if let Ok(mut cache) = decode_guard.inner.lock() {
                cache.decoding = false;
                if full_size {
                    cache.entries.retain(|(_, full), _| !full);
                }
                if cache.entries.len() >= MAX_CACHE_ENTRIES {
                    cache.entries.clear();
                }
                cache.entries.insert(decode_guard.key.clone(), entry);
                decode_guard.finished = true;
            }
            if decode_guard.finished {
                decode_guard.ctx.request_repaint();
            }
        });
        CacheEntry::Loading
    }
}

fn decode_image_bytes(
    ctx: &Context,
    texture_name: String,
    bytes: Vec<u8>,
    full_size: bool,
) -> Option<(TextureHandle, Vec2)> {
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
    let tex = ctx.load_texture(texture_name, color_image, TextureOptions::LINEAR);
    Some((tex, vec2(size[0] as f32, size[1] as f32)))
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
    decode_image_bytes(
        ctx,
        format!("attachment:{}:{}", abs_path.display(), full_size),
        bytes,
        full_size,
    )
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
    no_file_tools: bool,
    inputs: &Value,
) -> ComposerStripAction {
    let mut action = ComposerStripAction::default();
    if attachments.is_empty() {
        return action;
    }

    let strip = ScrollArea::horizontal()
        .id_salt("composer-attachments-strip")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                ui.add_space(4.);
                for (idx, att) in attachments.iter().enumerate() {
                    ui.push_id(("composer-att", idx, &att.id), |ui| {
                        // The file tool route can change while a draft is open.
                        // Keep this notice out of the attachment and the wire request.
                        let sent = input_kind(att)
                            .is_some_and(|kind| inputs[kind].is_object() && !name_only(inputs, att));
                        let notice = if name_only(inputs, att) {
                            Some((
                                tr("Name and size only"),
                                tr("The message carries the name and size of this file, not its content."),
                            ))
                        } else if !no_file_tools || att.is_image || sent {
                            None
                        } else if att.media_type == "inode/directory" {
                            Some((
                                tr("Path only"),
                                tr("This connection receives the folder path but cannot browse its contents."),
                            ))
                        } else {
                            Some((
                                tr("No file tools"),
                                tr("This connection cannot open the file. The message may include a text excerpt."),
                            ))
                        };
                        let caption = notice.map(|(label, _)| {
                            ui.painter().layout_no_wrap(
                                label.into(),
                                ty::emphasized(ty::label_small()),
                                t.primary,
                            )
                        });
                        let card_size = if att.is_image {
                            vec2(64., 64.)
                        } else {
                            let width = caption.as_ref().map_or(176., |line| {
                                (56. + line.size().x + 10.).ceil().max(176.)
                            });
                            vec2(width, 64.)
                        };
                        let (card_rect, _) = ui.allocate_exact_size(card_size, Sense::hover());

                        let card_resp = ui
                            .interact(
                                card_rect,
                                ui.make_persistent_id(("att-card", idx)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_ui(|ui| {
                                ui.label(&att.name);
                                if let Some((_, detail)) = notice {
                                    ui.label(detail);
                                }
                            });
                        card_resp.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::Button, card_resp.enabled(), &att.name)
                        });
                        if let Some((_, detail)) = notice {
                            ui.ctx().accesskit_node_builder(card_resp.id, |node| {
                                node.set_description(detail)
                            });
                        }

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
                            if let Some(CacheEntry::Loaded(tex, tex_size)) = att
                                .abs_path
                                .as_deref()
                                .map(|path| cache.get(ui.ctx(), path, false))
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
                            let text_w = (card_rect.right() - text_x - 24.).max(12.);
                            let third_line = caption.or_else(|| {
                                let text = att.text_preview.as_deref()?;
                                let snippet = text.split_whitespace().collect::<Vec<_>>().join(" ");
                                if snippet.is_empty() {
                                    return None;
                                }
                                let font = ty::code_small();
                                Some(p.layout_no_wrap(
                                    elide(p, &snippet, font.clone(), text_w),
                                    font,
                                    t.muted.gamma_multiply(0.85),
                                ))
                            });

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

                            // The end tells two files of one series apart.
                            let name_elided = crate::workspace::middle_elide(
                                p,
                                &att.name,
                                name_font.clone(),
                                text_w,
                            );
                            let meta_elided = elide(p, &meta_text, meta_font.clone(), text_w);

                            if let Some(line) = third_line {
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
                                p.galley(
                                    pos2(text_x, top + 40. - line.size().y * 0.5),
                                    line,
                                    t.muted,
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
    let (view, x) = (strip.inner_rect, strip.state.offset.x);
    if x > 1. {
        fade_edge(ui.painter(), view, true, t.paper);
    }
    if x + view.width() < strip.content_size.x - 1. {
        fade_edge(ui.painter(), view, false, t.paper);
    }

    action
}

/// More files continue past this side of the strip.
fn fade_edge(p: &Painter, view: Rect, left: bool, fill: Color32) {
    let width = 32_f32.min(view.width() * 0.25);
    let (solid, clear) = if left {
        (view.left(), view.left() + width)
    } else {
        (view.right(), view.right() - width)
    };
    let mut mesh = Mesh::default();
    for (x, color) in [(solid, fill), (clear, Color32::TRANSPARENT)] {
        mesh.colored_vertex(pos2(x, view.top()), color);
        mesh.colored_vertex(pos2(x, view.bottom()), color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    p.add(mesh);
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
            // The wrapping layout must see each card's size before positioning it.
            // A child scope here can grow past the bubble and move later replies.
            let card = |ui: &mut Ui, size: Vec2| {
                let (_, space) = ui.allocate_space(size);
                let rect = ui.layout().align_size_within_rect(size, space);
                let id = ui.make_persistent_id(("bubble-att", idx, &att.id));
                let response = ui
                    .interact(rect, id, Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(&att.name);
                response.widget_info(|| {
                    WidgetInfo::labeled(WidgetType::Button, response.enabled(), &att.name)
                });
                (rect, response)
            };
            if att.is_image {
                let size = vec2(88., 88.);
                let (rect, resp) = card(ui, size);
                let radius = CornerRadius::same(shape::MEDIUM);
                if let Some(CacheEntry::Loaded(tex, tex_size)) = att
                    .abs_path
                    .as_deref()
                    .map(|path| cache.get(ui.ctx(), path, false))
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
                let (rect, resp) = card(ui, vec2(pill_w, 44.));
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
        }
    });
    clicked
}

pub fn render_preview_modal(
    ctx: &Context,
    t: Theme,
    preview: &mut Option<Attachment>,
    remote: &mut Option<RemotePreview>,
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
        .area(Modal::default_area(Id::new("attachment-preview-modal-area")).fade_in(false))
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
                .is_some_and(|until| crate::design::motion::before_deadline(ctx, until));
            let text_copied = ui
                .data(|d| d.get_temp::<f64>(copied_text_id))
                .is_some_and(|until| crate::design::motion::before_deadline(ctx, until));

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
                        let copied_value = att
                            .abs_path
                            .as_deref()
                            .filter(|p| p.exists())
                            .map(scope::display_path)
                            .unwrap_or_else(|| att.relative_path.clone());
                        ctx.copy_text(copied_value);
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
                if let Some(remote_preview) = remote.as_ref() {
                    match remote_preview.state() {
                        PreviewRemoteState::Image(tex, tex_size) => {
                            render_fitted_image(ui, t, avail, &tex, tex_size);
                        }
                        PreviewRemoteState::Loading => {
                            render_centered_waiting(ui, t, tr("Loading preview…"));
                        }
                        PreviewRemoteState::Text { .. } | PreviewRemoteState::Unavailable => {
                            render_metadata_card(
                                ui,
                                t,
                                &att,
                                Some(tr("Image preview unavailable.")),
                            );
                        }
                    }
                } else if let Some(abs_path) = att.abs_path.as_deref() {
                    match cache.get(ctx, abs_path, true) {
                        CacheEntry::Loaded(tex, tex_size) => {
                            render_fitted_image(ui, t, avail, &tex, tex_size);
                        }
                        CacheEntry::Loading => {
                            render_centered_waiting(ui, t, tr("Loading preview…"));
                        }
                        CacheEntry::Failed => render_metadata_card(
                            ui,
                            t,
                            &att,
                            Some(tr("Image preview unavailable.")),
                        ),
                    }
                } else {
                    render_metadata_card(ui, t, &att, Some(tr("Image preview unavailable.")));
                }
            } else if let Some(remote_preview) = remote.as_ref() {
                match remote_preview.state() {
                    PreviewRemoteState::Loading => {
                        render_centered_waiting(ui, t, tr("Loading preview…"));
                    }
                    PreviewRemoteState::Text { content, truncated } => {
                        render_modal_text_body(
                            ui,
                            ctx,
                            t,
                            &att,
                            &content,
                            truncated,
                            copied_text_id,
                            text_copied,
                            now,
                        );
                    }
                    PreviewRemoteState::Image(_, _) | PreviewRemoteState::Unavailable => {
                        if let Some(excerpt) = att.text_preview.as_deref().filter(|s| !s.is_empty())
                        {
                            render_modal_text_body(
                                ui,
                                ctx,
                                t,
                                &att,
                                excerpt,
                                false,
                                copied_text_id,
                                text_copied,
                                now,
                            );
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
                }
            } else {
                let cached_text = modal_text_cached(ctx, &att);
                if let Some((content, truncated)) = cached_text {
                    render_modal_text_body(
                        ui,
                        ctx,
                        t,
                        &att,
                        &content,
                        truncated,
                        copied_text_id,
                        text_copied,
                        now,
                    );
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
        *remote = None;
        cache.clear_full_size();
    }
}

fn render_fitted_image(ui: &mut Ui, t: Theme, avail: Vec2, tex: &TextureHandle, tex_size: Vec2) {
    let max_img_w = avail.x.clamp(64., 720.);
    let max_img_h = avail.y.clamp(64., 520.);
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

fn render_centered_waiting(ui: &mut Ui, t: Theme, label: &str) {
    let avail = ui.available_size().max(Vec2::splat(1.));
    let label_size = ui
        .painter()
        .layout_no_wrap(
            label.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            t.muted,
        )
        .size();
    let content_w = (32. + ui.spacing().item_spacing.x + label_size.x + 8.).min(avail.x);
    let content_h = label_size.y.max(32.).min(avail.y);
    let (body_rect, _) = ui.allocate_exact_size(avail, Sense::hover());
    let slot = Rect::from_center_size(body_rect.center(), vec2(content_w, content_h));
    ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
        crate::design::motion::waiting(ui, t, label);
    });
}

#[allow(clippy::too_many_arguments)]
fn render_modal_text_body(
    ui: &mut Ui,
    ctx: &Context,
    t: Theme,
    att: &Attachment,
    content: &str,
    truncated: bool,
    copied_text_id: Id,
    text_copied: bool,
    now: f64,
) {
    ui.horizontal(|ui| {
        if truncated {
            ui.label(
                RichText::new(format_size(MAX_MODAL_TEXT_BYTES as u64))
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
                ctx.copy_text(content.to_owned());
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
                            RichText::new(content).font(ty::code_small()).color(t.text),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
        });
}

fn modal_text_cached(ctx: &Context, att: &Attachment) -> Option<(String, bool)> {
    let key = Id::new(("att-modal-text-cache", &att.id, att.abs_path.as_deref()));
    if let Some(cached) = ctx.data(|d| d.get_temp::<Option<(String, bool)>>(key)) {
        return cached;
    }
    let loaded = if let Some(path) = att.abs_path.as_deref() {
        if is_text_candidate(&att.name, &att.media_type) {
            read_utf8_bounded(path, MAX_MODAL_TEXT_BYTES)
                .or_else(|| att.text_preview.as_ref().map(|s| (s.clone(), false)))
        } else {
            att.text_preview.as_ref().map(|s| (s.clone(), false))
        }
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
    fn image_notice_distinguishes_service_advice_from_a_manual_refusal() {
        let photo = from_wire_json(
            None,
            &json!({"relative_path":"attachments-abcdef1234/1/photo.png"}),
        )
        .unwrap();
        let photos = [photo];
        assert!(image_notice(&Value::Null, &photos).is_none());
        let mut inputs = json!({"vision":{"source":"service","value":false,"sendable":true}});
        assert_eq!(
            image_notice(&inputs, &photos),
            Some((tr("The service says this model cannot read images."), false))
        );
        assert!(image_notice(&inputs, &[]).is_none());
        inputs["vision"]["source"] = json!("person");
        assert_eq!(
            image_notice(&inputs, &photos),
            Some((
                tr("You said this model cannot read images, so they will be refused."),
                true
            ))
        );
        inputs["vision"]["value"] = json!(true);
        assert!(image_notice(&inputs, &photos).is_none());
        inputs["vision"]["sendable"] = json!(false);
        assert_eq!(
            image_notice(&inputs, &photos),
            Some((tr("This connection cannot send images."), true))
        );
    }

    #[test]
    fn attachment_notices_follow_both_the_model_and_the_encoder() {
        let file = |name: &str| {
            from_wire_json(
                None,
                &json!({"relative_path":format!("attachments-abcdef1234/1/{name}")}),
            )
            .unwrap()
        };
        for (name, mime, kind) in [
            ("cue.WAV", "audio/wav", "audio"),
            ("tune.mp3", "audio/mpeg", "audio"),
            ("recording.m4a", "audio/mp4", "audio"),
            ("cue.aiff", "audio/aiff", "audio"),
            ("sample.pcm16", "audio/pcm16", "audio"),
            ("archive.PCM24", "audio/pcm24", "audio"),
            ("movie.mp4", "video/mp4", "video"),
            ("clip.webm", "video/webm", "video"),
            ("read.PDF", "application/pdf", "file"),
        ] {
            let item = file(name);
            assert_eq!(item.media_type, mime);
            assert_eq!(input_kind(&item), Some(kind));
            assert!(!name_only(&Value::Null, &item), "old daemon");
            let mut inputs = json!({});
            inputs[kind] = json!({"sendable":true,"value":null});
            assert!(name_only(&inputs, &item));
            inputs[kind]["value"] = json!(true);
            assert!(!name_only(&inputs, &item));
            inputs[kind]["sendable"] = json!(false);
            assert!(name_only(&inputs, &item));
        }
        let inputs = json!({"file":{"sendable":true,"value":true}});
        assert!(
            name_only(&inputs, &file("packed.zip")),
            "File support means PDF"
        );
        assert!(input_kind(&file("read.txt")).is_none());
    }

    #[test]
    fn imported_paths_detect_mime_text_preview_and_wire_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("attachments-abcdef1234/1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .unwrap();
        fs::write(dir.join("shot.png"), [0x89, b'P', b'N', b'G', 0, 1, 2]).unwrap();
        fs::write(dir.join("doc.pdf"), b"%PDF-1.7\x00binary").unwrap();

        let rs =
            from_imported_path(root.path(), "attachments-abcdef1234/1/main.rs".into()).unwrap();
        assert!(!rs.is_image);
        assert_eq!(rs.media_type, "text/x-rust");
        assert!(rs.text_preview.as_deref().unwrap().contains("fn main()"));

        let png =
            from_imported_path(root.path(), "attachments-abcdef1234/1/shot.png".into()).unwrap();
        assert!(png.is_image);
        assert_eq!(png.media_type, "image/png");
        assert!(png.text_preview.is_none());

        let pdf =
            from_imported_path(root.path(), "attachments-abcdef1234/1/doc.pdf".into()).unwrap();
        assert!(!pdf.is_image);
        assert_eq!(pdf.media_type, "application/pdf");
        assert!(pdf.text_preview.is_none());

        let wire = rs.to_wire_json();
        let back = from_wire_json(Some(root.path()), &wire).unwrap();
        assert_eq!(back.name, "main.rs");
        assert_eq!(back.relative_path, "attachments-abcdef1234/1/main.rs");
        assert_eq!(back.abs_path, Some(dir.join("main.rs")));
        assert_eq!(back.media_type, "text/x-rust");
        assert_eq!(back.size_bytes, rs.size_bytes);
        assert!(!back.is_image);
        assert_eq!(back.text_preview, rs.text_preview);
    }

    #[test]
    fn folderless_wire_attachments_validate_lexically_and_reject_traversal() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let wire = json!({"relative_path":"attachments-abcdef1234/notes.txt"});
        let folderless = from_wire_json(None, &wire).unwrap();
        assert!(folderless.abs_path.is_none());
        assert_eq!(folderless.name, "notes.txt");
        assert!(!folderless.belongs_to(None));
        assert!(!folderless.belongs_to(Some(root.path())));

        let mobile_wire = json!({
            "relative_path": "attachments-0123456789abcdef0123456789abcdef/photo.png",
            "size_bytes": 1024
        });
        let mobile = from_wire_json(None, &mobile_wire).unwrap();
        assert!(mobile.abs_path.is_none());
        assert!(mobile.is_image);
        assert_eq!(mobile.media_type, "image/png");

        for path in [
            "../secret.txt",
            "notes.txt",
            "/tmp/file",
            "attachments-abc/notes.txt",
            "attachments-abcdef1234/../file",
            "attachments-abcdef1234/0/file",
            "attachments-abcdef1234/13/file",
            "attachments-abcdef1234/1/../../file",
            "attachments-abcdef1234/1/.kepik",
            "attachments-abcdef1234/1/.kern ",
            "attachments-abcdef1234/1/a:b",
            "attachments-abcdef1234\\1\\file.txt",
            "attachments-abcdef1234/1/bad\nname.txt",
        ] {
            assert!(
                from_wire_json(None, &json!({"relative_path": path})).is_none(),
                "folderless accepted unsafe {path}"
            );
            assert!(
                from_wire_json(Some(root.path()), &json!({"relative_path": path})).is_none(),
                "workspace accepted unsafe {path}"
            );
        }

        let att = from_wire_json(Some(root.path()), &wire).unwrap();
        let abs = att.abs_path.as_ref().unwrap();
        fs::create_dir(root.path().join("attachments-abcdef1234")).unwrap();
        fs::write(abs, "original").unwrap();
        assert!(att.belongs_to(Some(root.path())));
        assert!(!att.belongs_to(Some(other.path())));
        assert!(!att.belongs_to(None));
        #[cfg(unix)]
        {
            fs::remove_file(abs).unwrap();
            let outside = other.path().join("private.txt");
            fs::write(&outside, "outside").unwrap();
            std::os::unix::fs::symlink(outside, abs).unwrap();
            assert!(!att.belongs_to(Some(root.path())));
            assert!(read_utf8_bounded(abs, 64).is_none());
        }
    }

    #[test]
    fn decode_guard_recovers_state_on_unfinished_drop_and_clear_full_size_frees_full_entries() {
        let ctx = Context::default();
        let cache = ThumbnailCache::default();
        let key = (PathBuf::from("panic-fixture.png"), true);
        {
            let mut inner = cache.inner.lock().unwrap();
            inner.decoding = true;
        }
        {
            let _guard = DecodeGuard {
                inner: cache.inner.clone(),
                key: key.clone(),
                ctx: ctx.clone(),
                finished: false,
            };
        }
        let inner = cache.inner.lock().unwrap();
        assert!(!inner.decoding);
        assert!(matches!(inner.entries.get(&key), Some(CacheEntry::Failed)));
        drop(inner);

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("shot.png");
        image::RgbImage::new(32, 32).save(&path).unwrap();
        let (thumb_tex, thumb_dims) = decode_image_texture(&ctx, &path, false).unwrap();
        let (full_tex, full_dims) = decode_image_texture(&ctx, &path, true).unwrap();
        {
            let mut inner = cache.inner.lock().unwrap();
            inner.entries.insert(
                (path.clone(), false),
                CacheEntry::Loaded(thumb_tex, thumb_dims),
            );
            inner.entries.insert(
                (path.clone(), true),
                CacheEntry::Loaded(full_tex, full_dims),
            );
        }
        cache.clear_full_size();
        let inner = cache.inner.lock().unwrap();
        assert!(inner.entries.contains_key(&(path.clone(), false)));
        assert!(!inner.entries.contains_key(&(path, true)));
    }

    #[test]
    fn base64_decoder_round_trips_and_enforces_bounds() {
        assert_eq!(
            decode_base64_bounded("SGVsbG8=", 16),
            Some(b"Hello".to_vec())
        );
        assert_eq!(decode_base64_bounded("YQ==", 16), Some(b"a".to_vec()));
        assert_eq!(decode_base64_bounded("YWI=", 16), Some(b"ab".to_vec()));
        assert_eq!(decode_base64_bounded("YWJj", 16), Some(b"abc".to_vec()));
        assert!(decode_base64_bounded("SGVsbG8=", 4).is_none());
        assert!(decode_base64_bounded("bad", 16).is_none());
        assert!(decode_base64_bounded("****", 16).is_none());
        assert!(decode_base64_bounded("", 16).is_none());
    }

    #[test]
    fn size_formatting_localizes_units() {
        assert_eq!(format_size_for(512, false), "512 B");
        assert_eq!(format_size_for(512, true), "512 o");
        assert_eq!(format_size_for(32 * 1024, false), "32 KB");
        assert_eq!(format_size_for(32 * 1024, true), "32 Ko");
        assert_eq!(format_size_for(2 * 1024 * 1024, false), "2 MB");
        assert_eq!(format_size_for(2 * 1024 * 1024, true), "2 Mo");
        assert_eq!(format_size_for(2 * 1024 * 1024 * 1024, false), "2.0 GB");
        assert_eq!(format_size_for(2 * 1024 * 1024 * 1024, true), "2.0 Go");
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
            &json!({"relative_path":"attachments-abcdef1234/note.txt"}),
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
                        action = render_composer_strip(
                            ui,
                            t,
                            std::slice::from_ref(&att),
                            &cache,
                            true,
                            true,
                            &Value::Null,
                        );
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
    fn strip_keeps_the_end_of_names_and_fades_where_more_files_remain() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let t = Theme::new(Color32::from_rgb(112, 76, 185), false, false);
        let cache = ThumbnailCache::default();
        let file = |name: &str| {
            let path = format!("attachments-abcdef1234/{name}");
            from_wire_json(None, &json!({"relative_path":path})).unwrap()
        };
        let files = [
            file("facture-septembre-2026-version-finale.pdf"),
            file("facture-septembre-2026-version-client.pdf"),
        ];
        let draw = |files: &[Attachment]| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(440., 120.))),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_composer_strip(ui, t, files, &cache, true, false, &Value::Null);
                });
            });
            let mut names = vec![];
            let mut fades = 0;
            for s in &out.shapes {
                match &s.shape {
                    egui::Shape::Text(txt) if txt.galley.job.text.contains(".pdf") => {
                        names.push(txt.galley.job.text.clone())
                    }
                    egui::Shape::Mesh(_) => fades += 1,
                    _ => {}
                }
            }
            (names, fades)
        };
        draw(&files);
        let (names, fades) = draw(&files);
        assert_eq!((names.len(), fades), (2, 0));
        assert_ne!(names[0], names[1]);
        let many = [files.clone(), files.clone(), files].concat();
        draw(&many);
        // Only the right side is cut before any scroll.
        assert_eq!(draw(&many).1, 1);
    }

    #[test]
    fn composer_strip_bubble_and_modal_render_without_panics() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("attachments-def0123456/1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notes.md"), "# Heading\nSome markdown content").unwrap();
        let att =
            from_imported_path(root.path(), "attachments-def0123456/1/notes.md".into()).unwrap();
        let folderless_att = from_wire_json(
            None,
            &json!({
                "relative_path": "attachments-0123456789abcdef0123456789abcdef/shot.png",
                "size_bytes": 2048
            }),
        )
        .unwrap();
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let t = Theme::new(egui::Color32::from_rgb(112, 76, 185), false, false);
        let cache = ThumbnailCache::default();
        let mut preview = Some(att.clone());
        let mut remote = None;

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_composer_strip(
                    ui,
                    t,
                    std::slice::from_ref(&att),
                    &cache,
                    true,
                    false,
                    &Value::Null,
                );
                ui.set_max_width(110.);
                let _ = render_bubble_attachments(
                    ui,
                    t,
                    &[att.clone(), folderless_att.clone()],
                    &cache,
                );
            });
            render_preview_modal(ctx, t, &mut preview, &mut remote, &cache);
        });

        let mut remote_preview = Some(folderless_att);
        let mut remote_state = Some(RemotePreview::loading(
            1,
            "s1".into(),
            "attachments-0123456789abcdef0123456789abcdef/shot.png".into(),
        ));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_preview_modal(ctx, t, &mut remote_preview, &mut remote_state, &cache);
        });
    }
}

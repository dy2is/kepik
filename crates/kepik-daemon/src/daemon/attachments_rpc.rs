//! File and image attachment upload, workspace-confined preview, and turn
//! materialization (`upload_attachment`, `attachment_preview`, and chat/queue
//! attachment resolution).

use super::{create_private_dir, create_private_dir_all, Daemon};
use crate::wire::{invalid, session_id_from};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use kepik_core::provider::{MediaKind, MediaPart};
use kepik_core::Journal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

pub(crate) const MAX_ATTACHMENT_DECODED_BYTES: usize = 12 * 1024 * 1024;
const MAX_ATTACHMENT_BASE64_CHARS: usize = 17 * 1024 * 1024;
const MAX_IMAGE_MEDIA_BYTES: usize = 8 * 1024 * 1024;
const MAX_PREVIEW_IMAGE_BYTES: u64 = MAX_IMAGE_MEDIA_BYTES as u64;
const MAX_IMAGES_PER_TURN: usize = 6;
// Preserve the old maximum payload of six full-size images for mixed turns.
const MAX_TURN_MEDIA_BYTES: usize = MAX_IMAGES_PER_TURN * MAX_IMAGE_MEDIA_BYTES;
const MAX_ATTACHMENTS_PER_TURN: usize = 16;
const MAX_UPLOAD_TEXT_PREVIEW_CHARS: usize = 400;
const MAX_PREVIEW_TEXT_BYTES: usize = 32 * 1024;
const MAX_PROMPT_EXCERPT_CHARS: usize = 4000;
const MAX_OUTSIDE_CWD_PROMPT_EXCERPT_CHARS: usize = 16_000;
const MAX_DIR_SIZE_WALK_ENTRIES: usize = 512;
const MAX_FILENAME_CHARS: usize = 120;
const DIRECTORY_MIME: &str = "inode/directory";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct AttachmentInput {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_image: Option<bool>,
}

pub(crate) struct ResolvedTurnAttachments {
    pub effective_prompt: String,
    pub media_parts: Vec<MediaPart>,
    pub attachment_metas: Vec<Value>,
}

#[derive(Default)]
struct MediaBudget {
    images: usize,
    bytes: usize,
}

impl MediaBudget {
    fn reserve(&mut self, image: bool, bytes: usize) -> io::Result<()> {
        if bytes == 0 {
            return Err(invalid(
                "Cannot send empty media. Remove the empty attachment.",
            ));
        }
        if image && (self.images >= MAX_IMAGES_PER_TURN || bytes > MAX_IMAGE_MEDIA_BYTES) {
            return Err(invalid("A turn allows up to six images of 8 MiB each."));
        }
        if bytes > MAX_TURN_MEDIA_BYTES - self.bytes {
            return Err(invalid("Combined media exceeds 48 MiB for one turn."));
        }
        self.images += usize::from(image);
        self.bytes += bytes;
        Ok(())
    }
}

pub(crate) fn parse_attachments_param(params: &Value) -> io::Result<Vec<Value>> {
    let Some(raw) = params.get("attachments") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let items = raw
        .as_array()
        .ok_or_else(|| invalid("attachments must be an array"))?;
    if items.len() > MAX_ATTACHMENTS_PER_TURN {
        return Err(invalid(format!(
            "Too many attachments (maximum {MAX_ATTACHMENTS_PER_TURN})."
        )));
    }
    let mut normalized = Vec::with_capacity(items.len());
    let mut images = 0;
    let mut seen_staged = BTreeSet::new();
    for item in items {
        if item.get("data_base64").is_some() {
            return Err(invalid("Use upload_attachment before sending a message."));
        }
        let mut parsed: AttachmentInput = serde_json::from_value(item.clone())
            .map_err(|_| invalid("Invalid attachment entry."))?;
        parsed.name = sanitize_attachment_filename(&parsed.name)?;
        if let Some(id) = &parsed.staged_id {
            validate_upload_id(id)?;
            if !seen_staged.insert(id.to_ascii_lowercase()) {
                return Err(invalid("Duplicate staged attachment id."));
            }
            parsed.relative_path = None;
        } else {
            let rel = parsed
                .relative_path
                .as_deref()
                .ok_or_else(|| invalid("Missing attachment path."))?;
            validate_import_path(rel)?;
        }
        if parsed
            .media_type
            .as_ref()
            .is_some_and(|mime| mime.len() > 128 || mime.chars().any(char::is_control))
        {
            return Err(invalid("Invalid attachment media type."));
        }
        let mime = attachment_mime(
            &parsed.name,
            parsed.media_type.as_deref(),
            parsed.relative_path.as_deref(),
        );
        if is_image_mime(&mime) {
            images += 1;
            if images > MAX_IMAGES_PER_TURN {
                return Err(invalid(format!(
                    "Too many images in one turn (maximum {MAX_IMAGES_PER_TURN})."
                )));
            }
        }
        normalized.push(
            serde_json::to_value(&parsed)
                .map_err(|e| invalid(format!("Invalid attachment entry: {e}")))?,
        );
    }
    Ok(normalized)
}

pub(crate) fn sanitize_attachment_filename(raw: &str) -> io::Result<String> {
    let trimmed = raw.trim();
    let reserved = |c: char| {
        c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    };
    // Desktop preserves the selected leaf. Internal dots in a plain name
    // (draft..old.txt) are data, never a parent segment in a supplied path.
    let internal_dots =
        !trimmed.starts_with("..") && !trimmed.ends_with('.') && !raw.chars().any(reserved);
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.ends_with(['/', '\\'])
        || (trimmed.contains("..") && !internal_dots)
    {
        return Err(invalid("Invalid attachment filename."));
    }
    let leaf = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    if leaf.is_empty() || leaf == "." || leaf == ".." {
        return Err(invalid("Invalid attachment filename."));
    }
    let mut sanitized: String = leaf
        .chars()
        .map(|c| if reserved(c) { '_' } else { c })
        .collect();
    sanitized = sanitized.trim_end_matches(['.', ' ']).to_owned();
    if sanitized.is_empty()
        || sanitized == "."
        || sanitized == ".."
        || sanitized.eq_ignore_ascii_case(".kepik")
        || sanitized.eq_ignore_ascii_case(".kern")
    {
        return Err(invalid("Invalid attachment filename."));
    }
    if sanitized.chars().count() > MAX_FILENAME_CHARS {
        if let Some((stem, ext)) = sanitized.rsplit_once('.') {
            if !ext.is_empty() && ext.chars().count() <= 16 {
                let keep_stem = MAX_FILENAME_CHARS - ext.chars().count() - 1;
                let truncated_stem: String = stem.chars().take(keep_stem).collect();
                let truncated_stem = truncated_stem.trim_end_matches(['.', ' ']);
                if !truncated_stem.is_empty() {
                    return Ok(format!("{truncated_stem}.{ext}"));
                }
            }
        }
        sanitized = sanitized
            .chars()
            .take(MAX_FILENAME_CHARS)
            .collect::<String>()
            .trim_end_matches(['.', ' '])
            .to_owned();
        if sanitized.is_empty() {
            return Err(invalid("Invalid attachment filename."));
        }
    }
    Ok(sanitized)
}

fn validate_upload_id(id: &str) -> io::Result<()> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Invalid staged attachment id."));
    }
    Ok(())
}

fn validate_relative_workspace_path(rel: &str) -> io::Result<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.starts_with(['/', '\\'])
        || trimmed.contains(':')
    {
        return Err(invalid("Unsafe attachment path."));
    }
    let normalized = trimmed.replace('\\', "/");
    let mut out = PathBuf::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(invalid("Unsafe attachment path."));
        }
        let key = seg.trim_end_matches(['.', ' ']);
        if key.eq_ignore_ascii_case(".kepik") || key.eq_ignore_ascii_case(".kern") {
            return Err(invalid("Unsafe attachment path."));
        }
        out.push(seg);
    }
    for component in out.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(invalid("Unsafe attachment path."));
        }
    }
    Ok(out)
}

/// Mobile uploads have one leaf, Desktop imports have one numbered slot.
fn validate_import_path(rel: &str) -> io::Result<PathBuf> {
    let path = validate_relative_workspace_path(rel)?;
    let mut parts = rel.split('/');
    let batch = parts
        .next()
        .and_then(|s| s.strip_prefix("attachments-"))
        .ok_or_else(|| invalid("Expected an imported attachment."))?;
    if !matches!(batch.len(), 10 | 32)
        || !batch.bytes().all(|b| b.is_ascii_hexdigit())
        || rel.contains('\\')
    {
        return Err(invalid("Invalid attachment batch."));
    }
    let rest = parts.collect::<Vec<_>>();
    match rest.as_slice() {
        [_] => {}
        [slot, _] if slot.parse::<usize>().is_ok_and(|n| (1..=12).contains(&n)) => {}
        _ => return Err(invalid("Invalid attachment path.")),
    }
    Ok(path)
}

fn try_confined_entry(root: &Path, rel: &Path, allow_dir: bool) -> io::Result<Option<PathBuf>> {
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid("Attachment storage is unavailable.")),
    };
    let file = root.join(rel);
    let meta = match std::fs::symlink_metadata(&file) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid("Attachment not found.")),
    };
    if meta.file_type().is_symlink() {
        return Err(invalid("Attachment links are not allowed."));
    }
    let canonical = file
        .canonicalize()
        .map_err(|_| invalid("Attachment not found."))?;
    if canonical != file || !canonical.starts_with(&root) {
        return Err(invalid("Attachment links are not allowed."));
    }
    if meta.is_file() || (allow_dir && meta.is_dir()) {
        Ok(Some(canonical))
    } else {
        Err(invalid("Attachment is not a regular file."))
    }
}

fn confined_entry(root: &Path, rel: &Path, allow_dir: bool) -> io::Result<PathBuf> {
    try_confined_entry(root, rel, allow_dir)?.ok_or_else(|| invalid("Attachment not found."))
}

fn bounded_dir_size(root: &Path) -> u64 {
    let mut total: u64 = 0;
    let mut visited: usize = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if visited >= MAX_DIR_SIZE_WALK_ENTRIES {
                return total;
            }
            visited += 1;
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x0400 != 0 {
                    continue;
                }
            }
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    total
}

fn save_upload(root: &Path, batch: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
    let dir = root.join(batch);
    create_private_dir(&dir)?;
    let file_path = dir.join(name);
    let write_result = (|| {
        let mut file = std::fs::File::create_new(&file_path)?;
        file.write_all(bytes)
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&file_path);
        let _ = std::fs::remove_dir(&dir);
        return Err(err);
    }
    Ok(())
}

fn read_attachment(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_ATTACHMENT_DECODED_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ATTACHMENT_DECODED_BYTES {
        return Err(invalid("Attachment exceeds 12 MiB limit."));
    }
    Ok(bytes)
}

fn decode_attachment_base64(raw: &str) -> io::Result<Vec<u8>> {
    if raw.len() > MAX_ATTACHMENT_BASE64_CHARS {
        return Err(invalid("Attachment exceeds 12 MiB limit."));
    }
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | ' '))
        .collect();
    let decoded = BASE64_STANDARD
        .decode(cleaned.as_bytes())
        .map_err(|_| invalid("Invalid base64 attachment payload."))?;
    if decoded.len() > MAX_ATTACHMENT_DECODED_BYTES {
        return Err(invalid("Attachment exceeds 12 MiB limit."));
    }
    Ok(decoded)
}

fn base_mime(mime: &str) -> &str {
    mime.split(';').next().unwrap_or(mime).trim()
}

pub(super) fn images_disabled() -> io::Error {
    invalid("Images are disabled for this model. Change the model settings or remove the image.")
}

fn is_image_mime(mime: &str) -> bool {
    MediaKind::of(mime) == Some(MediaKind::Image)
}

pub(super) fn contains_image(attachments: &[Value]) -> bool {
    attachments.iter().any(|entry| {
        let mime = attachment_mime(
            entry["name"].as_str().unwrap_or_default(),
            entry["media_type"].as_str(),
            entry["relative_path"].as_str(),
        );
        is_image_mime(&mime)
    })
}

// A display name or generic label must not turn a known media file into a
// prompt excerpt. Staged entries have no relative path after parsing.
fn attachment_mime(name: &str, supplied: Option<&str>, relative_path: Option<&str>) -> String {
    let mime = infer_mime_type(name, supplied);
    if let Some(path) =
        relative_path.filter(|_| mime != DIRECTORY_MIME && MediaKind::of(&mime).is_none())
    {
        let imported = infer_mime_type(path, None);
        if MediaKind::of(&imported).is_some() {
            return imported;
        }
    }
    mime
}

fn infer_mime_type(name: &str, supplied: Option<&str>) -> String {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let inferred = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "weba" => "audio/webm",
        "aif" | "aiff" => "audio/aiff",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mpg" | "mpeg" => "video/mpeg",
        "ogv" => "video/ogg",
        "3gp" => "video/3gpp",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" | "env" | "gitignore" => "text/plain",
        "json" | "jsonl" => "application/json",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "csv" => "text/csv",
        "toml" => "application/toml",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "pdf" => "application/pdf",
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "kt" | "kts" | "java" | "c" | "cpp" | "cc"
        | "h" | "hpp" | "go" | "sh" | "sql" | "gradle" => "text/plain",
        _ => "application/octet-stream",
    };
    if let Some(raw) = supplied.map(base_mime).filter(|s| !s.is_empty()) {
        let lower = raw.to_ascii_lowercase();
        // A known extension decides between media and text: `main.ts` is often
        // declared as video, and a picture as a generic type.
        let contradicted = match MediaKind::of(&lower) {
            Some(_) => text_mime(inferred),
            None => lower != DIRECTORY_MIME && MediaKind::of(inferred).is_some(),
        };
        if lower != "application/octet-stream" && !contradicted {
            return lower;
        }
    }
    inferred.to_owned()
}

/// A media type that only the client declared does not hide a readable file.
fn content_mime(mime: String, name: &str, path: &str, bytes: &[u8]) -> String {
    let named = |name| MediaKind::of(&infer_mime_type(name, None)).is_some();
    if MediaKind::of(&mime).is_some()
        && !named(name)
        && !named(path)
        && decode_text(bytes).is_some()
    {
        return "text/plain".into();
    }
    mime
}

fn text_mime(mime: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/toml"
                | "application/yaml"
                | "application/xml"
                | "application/sql"
        )
}

/// The type never hides a readable file: only its bytes, or a known media
/// type, keep it out of the prompt.
fn extract_text_preview(mime: &str, bytes: &[u8], max_chars: usize) -> Option<String> {
    // Audio, video and PDF can contain valid UTF-8. Never excerpt their bytes.
    if MediaKind::of(mime).is_some() {
        return None;
    }
    let text = decode_text(bytes)?;
    // Colour codes and page breaks are common in logs. They mean nothing here.
    Some(
        text.chars()
            .filter(|c| !matches!(c, '\u{1b}' | '\u{c}'))
            .take(max_chars)
            .collect(),
    )
}

/// UTF-8, or UTF-16 with its byte order mark (common on Windows). A buffer cut
/// inside its last character is still text.
fn decode_text(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let utf16 = |unit: fn([u8; 2]) -> u16| {
        let mut units: Vec<u16> = bytes[2..]
            .as_chunks()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect();
        units.pop_if(|last| (0xd800..0xdc00).contains(last));
        String::from_utf16(&units).ok().map(Cow::Owned)
    };
    let text = if bytes.starts_with(&[0xff, 0xfe]) {
        utf16(u16::from_le_bytes)?
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        utf16(u16::from_be_bytes)?
    } else {
        match std::str::from_utf8(bytes) {
            Ok(text) => Cow::Borrowed(text),
            Err(err) if err.error_len().is_none() => {
                Cow::Borrowed(std::str::from_utf8(&bytes[..err.valid_up_to()]).ok()?)
            }
            Err(_) => return None,
        }
    };
    let pdf = text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("%PDF-");
    let binary = text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n' | '\u{1b}' | '\u{c}'));
    (!pdf && !binary).then_some(text)
}

fn format_byte_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

impl Daemon {
    /// A client-supplied cwd is never a grant to write into that directory.
    /// Without a verified project or a private managed folder, keep uploads
    /// with the session and share text excerpts and images with the model.
    fn attachment_storage_root(&self, journal: &Journal) -> io::Result<(PathBuf, bool)> {
        let meta = journal.meta();
        if let Some(cwd) = meta
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let path = Path::new(cwd);
            let project = self.config.project_files_for(path)?;
            if let Some(files) = project {
                return Ok((files.workspace_root().to_owned(), true));
            }
            if self.is_managed_conversation_cwd(cwd)
                && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
                && path
                    .canonicalize()
                    .is_ok_and(|actual| self.is_managed_conversation_cwd(&actual.to_string_lossy()))
            {
                return Ok((path.to_owned(), true));
            }
        }
        Ok((journal.session_dir().join("uploads"), false))
    }

    pub(super) fn attachment_root(&self, journal: &Journal) -> io::Result<PathBuf> {
        let (root, in_cwd) = self.attachment_storage_root(journal)?;
        if !in_cwd {
            create_private_dir_all(&root)?;
        }
        Ok(root)
    }

    /// Resolve an already-imported attachment (after `validate_import_path`),
    /// returning `(canonical_path, stored_inside_cwd)`.
    fn resolve_existing_attachment(
        &self,
        journal: &Journal,
        rel: &Path,
        allow_dir: bool,
    ) -> io::Result<(PathBuf, bool)> {
        let (primary_root, primary_in_cwd) = self.attachment_storage_root(journal)?;
        if let Some(found) = try_confined_entry(&primary_root, rel, allow_dir)? {
            return Ok((found, primary_in_cwd));
        }
        if !primary_in_cwd && !self.config.folderless {
            let meta = journal.meta();
            if let Some(cwd) = meta
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let cwd_path = Path::new(cwd);
                if cwd_path.is_absolute() && cwd_path.is_dir() {
                    if let (Ok(canonical_cwd), Ok(canonical_home)) = (
                        cwd_path.canonicalize(),
                        self.config.kepik_home.canonicalize(),
                    ) {
                        if !canonical_cwd.starts_with(&canonical_home)
                            && !canonical_home.starts_with(&canonical_cwd)
                        {
                            if let Some(found) = try_confined_entry(&canonical_cwd, rel, allow_dir)?
                            {
                                return Ok((found, true));
                            }
                        }
                    }
                }
            }
        }
        Err(invalid("Attachment not found."))
    }

    pub(super) fn upload_attachment(&self, params: &Value) -> io::Result<Value> {
        let raw_name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("upload_attachment requires name"))?;
        let safe_name = sanitize_attachment_filename(raw_name)?;
        let data_b64 = params
            .get("data_base64")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("upload_attachment requires data_base64"))?;
        let bytes = decode_attachment_base64(data_b64)?;
        let media_type = content_mime(
            infer_mime_type(&safe_name, params.get("media_type").and_then(Value::as_str)),
            &safe_name,
            "",
            &bytes,
        );
        let is_image = is_image_mime(&media_type);
        let text_preview = extract_text_preview(&media_type, &bytes, MAX_UPLOAD_TEXT_PREVIEW_CHARS);

        if is_image && bytes.len() > MAX_IMAGE_MEDIA_BYTES {
            return Err(invalid("Image exceeds 8 MiB per-image limit."));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (rel_path, staged_id) = if ["session_id", "session", "sid"]
            .iter()
            .any(|key| params.get(key).is_some_and(|v| !v.is_null()))
        {
            let sid = session_id_from(params, "upload_attachment")?;
            let journal = self.open_client_journal(sid)?;
            if self.config.paired_read_only() {
                return Err(invalid("This project is read-only."));
            }
            let root = self.attachment_root(&journal)?;
            let batch = format!("attachments-{id}");
            save_upload(&root, &batch, &safe_name, &bytes)?;
            (format!("{batch}/{safe_name}"), Value::Null)
        } else {
            let root = self.config.kepik_home.join("staged_uploads");
            create_private_dir_all(&root)?;
            save_upload(&root, &id, &safe_name, &bytes)?;
            (format!("staged_uploads/{id}/{safe_name}"), json!(id))
        };

        Ok(json!({
            "id": id,
            "name": safe_name,
            "relative_path": rel_path,
            "staged_id": staged_id,
            "media_type": media_type,
            "size_bytes": bytes.len(),
            "is_image": is_image,
            "text_preview": text_preview,
        }))
    }

    pub(super) fn attachment_preview(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "attachment_preview")?;
        let rel = params
            .get("relative_path")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("attachment_preview requires relative_path"))?;
        let journal = self.open_client_journal(session_id)?;
        let rel_path = validate_import_path(rel)?;
        let (canonical_file, _) = self.resolve_existing_attachment(&journal, &rel_path, false)?;
        let file_meta = std::fs::metadata(&canonical_file)?;
        let size_bytes = file_meta.len();
        let name = canonical_file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("attachment")
            .to_owned();
        let media_type = infer_mime_type(&name, None);
        let is_image = is_image_mime(&media_type);

        let (data_base64, text_preview) = if is_image {
            let b64 = if size_bytes <= MAX_PREVIEW_IMAGE_BYTES {
                let bytes = read_attachment(&canonical_file)?;
                Some(BASE64_STANDARD.encode(&bytes))
            } else {
                None
            };
            (b64, None)
        } else {
            let mut file = std::fs::File::open(&canonical_file)?;
            let mut buf = Vec::with_capacity((size_bytes as usize).min(MAX_PREVIEW_TEXT_BYTES));
            (&mut file)
                .take(MAX_PREVIEW_TEXT_BYTES as u64)
                .read_to_end(&mut buf)?;
            let preview = extract_text_preview(&media_type, &buf, MAX_PREVIEW_TEXT_BYTES);
            (None, preview)
        };

        Ok(json!({
            "name": name,
            "relative_path": rel_path.to_string_lossy().replace('\\', "/"),
            "media_type": media_type,
            "size_bytes": size_bytes,
            "is_image": is_image,
            "data_base64": data_base64,
            "text_preview": text_preview,
        }))
    }

    #[cfg(test)]
    pub(crate) fn resolve_turn_attachments(
        &self,
        journal: &Journal,
        raw_prompt: &str,
        attachments: &[Value],
    ) -> io::Result<ResolvedTurnAttachments> {
        self.resolve_turn_attachments_with_inputs(
            journal,
            raw_prompt,
            attachments,
            Default::default(),
        )
    }

    pub(super) fn resolve_turn_attachments_with_inputs(
        &self,
        journal: &Journal,
        raw_prompt: &str,
        attachments: &[Value],
        inputs: super::settings::ModelInputs,
    ) -> io::Result<ResolvedTurnAttachments> {
        if attachments.len() > MAX_ATTACHMENTS_PER_TURN {
            return Err(invalid(format!(
                "Too many attachments (maximum {MAX_ATTACHMENTS_PER_TURN})."
            )));
        }
        let (write_root, write_in_cwd) = self.attachment_storage_root(journal)?;
        let mut effective_prompt = raw_prompt.to_owned();
        let mut media_parts = Vec::new();
        let mut budget = MediaBudget::default();
        let mut attachment_metas = Vec::with_capacity(attachments.len());
        let mut pending = Vec::new();
        let mut seen_staged = BTreeSet::new();
        for raw in attachments {
            let parsed: AttachmentInput = serde_json::from_value(raw.clone())
                .map_err(|_| invalid("Invalid attachment metadata."))?;
            let name = sanitize_attachment_filename(&parsed.name)?;
            let mut media_type = attachment_mime(
                &name,
                parsed.media_type.as_deref(),
                parsed.relative_path.as_deref(),
            );
            if is_image_mime(&media_type) && inputs.images_refused {
                return Err(images_disabled());
            }
            let (path, rel, stored_inside_cwd) = if let Some(id) = &parsed.staged_id {
                validate_upload_id(id)?;
                if !seen_staged.insert(id.to_ascii_lowercase()) {
                    return Err(invalid("Duplicate staged attachment id."));
                }
                if self.config.paired_read_only() {
                    return Err(invalid("This project is read-only."));
                }
                let staging = self.config.kepik_home.join("staged_uploads");
                let path = confined_entry(&staging, &Path::new(id).join(&name), false)?;
                let batch = format!("attachments-{id}");
                let rel = format!("{batch}/{name}");
                (path, rel, write_in_cwd)
            } else {
                let rel = parsed
                    .relative_path
                    .ok_or_else(|| invalid("Missing attachment path."))?;
                let rel_path = validate_import_path(&rel)?;
                let (path, stored_inside_cwd) = self.resolve_existing_attachment(
                    journal,
                    &rel_path,
                    media_type == DIRECTORY_MIME,
                )?;
                (path, rel, stored_inside_cwd)
            };
            let mut text_preview = None;
            let size_bytes: u64 = if path.is_dir() {
                if stored_inside_cwd {
                    effective_prompt.push_str(&format!("\n\n[Attached folder: {rel}]"));
                } else {
                    effective_prompt.push_str(&format!(
                        "\n\n[Attached folder: {name}, stored in session uploads outside project workspace]"
                    ));
                }
                bounded_dir_size(&path)
            } else {
                let bytes = read_attachment(&path)?;
                let len = bytes.len() as u64;
                media_type = content_mime(media_type, &name, &rel, &bytes);
                let send = match MediaKind::of(&media_type) {
                    Some(MediaKind::Image) => inputs.send.vision,
                    Some(MediaKind::Audio) => inputs.send.audio,
                    Some(MediaKind::Video) => inputs.send.video,
                    Some(MediaKind::File) => inputs.send.file,
                    None => false,
                };
                if send {
                    budget.reserve(is_image_mime(&media_type), bytes.len())?;
                    media_parts.push(MediaPart {
                        media_type: media_type.clone(),
                        data: BASE64_STANDARD.encode(&bytes),
                    });
                } else if let Some(excerpt) = extract_text_preview(
                    &media_type,
                    &bytes,
                    if stored_inside_cwd {
                        MAX_PROMPT_EXCERPT_CHARS
                    } else {
                        MAX_OUTSIDE_CWD_PROMPT_EXCERPT_CHARS
                    },
                ) {
                    let size = format_byte_size(len);
                    if stored_inside_cwd {
                        effective_prompt.push_str(&format!("\n\n[Attached file: {rel} ({size})]"));
                    } else {
                        effective_prompt.push_str(&format!(
                            "\n\n[Attached file: {name} ({size}), stored in session uploads outside project workspace]"
                        ));
                    }
                    text_preview = Some(
                        excerpt
                            .chars()
                            .take(MAX_UPLOAD_TEXT_PREVIEW_CHARS)
                            .collect::<String>(),
                    );
                    effective_prompt.push_str("\n[File excerpt]\n");
                    effective_prompt.push_str(&excerpt);
                    effective_prompt.push_str("\n[/File excerpt]");
                } else {
                    // Project tools can open the file, so say where it is.
                    let shown = if stored_inside_cwd { &rel } else { &name };
                    let size = format_byte_size(len);
                    effective_prompt.push_str(&format!("\n\n[Attached file: {shown} ({size})]"));
                }
                if let Some(id) = parsed.staged_id {
                    pending.push((id, path, name.clone(), bytes));
                }
                len
            };
            attachment_metas.push(json!({
                "name": name,
                "relative_path": rel,
                "media_type": media_type,
                "size_bytes": size_bytes,
                "is_image": is_image_mime(&media_type),
                "text_preview": text_preview,
            }));
        }
        // Validate the entire batch before consuming any staged draft.
        if !pending.is_empty() {
            if !write_in_cwd {
                create_private_dir_all(&write_root)?;
            }
            let mut created_dirs = Vec::with_capacity(pending.len());
            for (id, _, name, bytes) in &pending {
                let batch = format!("attachments-{id}");
                if let Err(err) = save_upload(&write_root, &batch, name, bytes) {
                    for dir in created_dirs.into_iter().rev() {
                        let _ = std::fs::remove_dir_all(&dir);
                    }
                    return Err(err);
                }
                created_dirs.push(write_root.join(&batch));
            }
            for (_, path, _, _) in pending {
                let _ = std::fs::remove_file(&path);
                if let Some(dir) = path.parent() {
                    let _ = std::fs::remove_dir(dir);
                }
            }
        }

        Ok(ResolvedTurnAttachments {
            effective_prompt,
            media_parts,
            attachment_metas,
        })
    }
}

#[cfg(test)]
mod inputs_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DaemonConfig;
    use kepik_types::RpcRequest;

    const ONE_BY_ONE_PNG_B64: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";

    #[tokio::test]
    async fn internal_dots_survive_desktop_import_without_allowing_parent_paths() {
        let home = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(home.path())).unwrap();
        let session = d.new_session(&json!({"model":"fixture"})).unwrap();
        let journal = d.open_client_journal(&session.session_id).unwrap();
        let root = Path::new(&session.cwd);
        let file = "attachments-abcdef1234/1/draft..old.txt";
        let folder = "attachments-abcdef1234/2/notes..old";
        std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        std::fs::write(root.join(file), "old draft").unwrap();
        std::fs::create_dir_all(root.join(folder)).unwrap();
        let entries = parse_attachments_param(&json!({"attachments":[
            {"name":"draft..old.txt","relative_path":file,"media_type":"text/plain"},
            {"name":"notes..old","relative_path":folder,"media_type":"inode/directory"}
        ]}))
        .unwrap();
        let result = d.resolve_turn_attachments(&journal, "", &entries).unwrap();
        assert_eq!(result.attachment_metas[0]["name"], "draft..old.txt");
        assert_eq!(result.attachment_metas[1]["relative_path"], folder);
        assert!(result.effective_prompt.contains("old draft"));
        assert!(result.effective_prompt.contains(folder));

        for name in [
            "..",
            "../escape.txt",
            r"hidden\..\escape.txt",
            "folder/.. /escape.txt",
            "drive:..file",
            "bad..name?",
            "bad..\nname",
            "bad..",
            ".kepik",
            ".kern",
        ] {
            assert!(sanitize_attachment_filename(name).is_err(), "{name:?}");
        }
        assert!(parse_attachments_param(&json!({"attachments":[{
            "name":"draft..old.txt","relative_path":"attachments-abcdef1234/../draft..old.txt"
        }]}))
        .is_err());
    }

    #[tokio::test]
    async fn upload_and_preview_attachment_work_and_reject_traversal() {
        let root = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();

        let created = d
            .handle_request(RpcRequest::new("1", "new", json!({"model": "fixture"})))
            .await
            .result
            .unwrap();
        let sid = created["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let cwd = PathBuf::from(created["session"]["cwd"].as_str().unwrap());

        // Upload image into session workspace.
        let img_res = d
            .handle_request(RpcRequest::new(
                "2",
                "upload_attachment",
                json!({
                    "session_id": sid,
                    "name": "../../evil/dir/pic.png",
                    "data_base64": ONE_BY_ONE_PNG_B64
                }),
            ))
            .await;
        assert!(img_res.error.is_some(), "must reject .. in filename");

        let img_ok = d
            .handle_request(RpcRequest::new(
                "3",
                "upload_attachment",
                json!({
                    "session_id": sid,
                    "name": "folder/photo.png",
                    "data_base64": ONE_BY_ONE_PNG_B64
                }),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(img_ok["name"], "photo.png");
        assert_eq!(img_ok["is_image"], true);
        assert_eq!(img_ok["media_type"], "image/png");
        let img_rel = img_ok["relative_path"].as_str().unwrap();
        assert!(img_rel.starts_with("attachments-"));
        assert!(cwd.join(img_rel).is_file());

        // Upload UTF-8 text file.
        let txt_ok = d
            .handle_request(RpcRequest::new(
                "4",
                "upload_attachment",
                json!({
                    "session_id": sid,
                    "name": "notes.md",
                    "data_base64": BASE64_STANDARD.encode(b"# Hello\nworld")
                }),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(txt_ok["is_image"], false);
        assert_eq!(txt_ok["media_type"], "text/markdown");
        assert_eq!(txt_ok["text_preview"], "# Hello\nworld");
        let txt_rel = txt_ok["relative_path"].as_str().unwrap();

        // Preview image & text.
        let img_preview = d
            .handle_request(RpcRequest::new(
                "5",
                "attachment_preview",
                json!({"session_id": sid, "relative_path": img_rel}),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(img_preview["is_image"], true);
        assert_eq!(img_preview["data_base64"], ONE_BY_ONE_PNG_B64);

        let txt_preview = d
            .handle_request(RpcRequest::new(
                "6",
                "attachment_preview",
                json!({"session_id": sid, "relative_path": txt_rel}),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(txt_preview["is_image"], false);
        assert_eq!(txt_preview["text_preview"], "# Hello\nworld");

        // Traversal rejection on attachment_preview.
        let outside_file = root.path().join("secret.txt");
        std::fs::write(&outside_file, b"top-secret").unwrap();
        for bad in [
            "../secret.txt",
            "../../secret.txt",
            "/etc/passwd",
            ".kepik/config",
            "attachments-0000000000/../../secret.txt",
        ] {
            let refused = d
                .handle_request(RpcRequest::new(
                    "7",
                    "attachment_preview",
                    json!({"session_id": sid, "relative_path": bad}),
                ))
                .await;
            assert!(refused.error.is_some(), "expected refusal for {bad}");
        }
    }

    #[tokio::test]
    async fn attachment_preview_and_delivery_reject_unrelated_files_and_links() {
        let home = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(home.path())).unwrap();
        let session = d.new_session(&json!({"model":"fixture"})).unwrap();
        let journal = d.open_client_journal(&session.session_id).unwrap();
        let root = Path::new(&session.cwd);
        std::fs::write(root.join("other.txt"), "not imported").unwrap();
        let refuse = |rel: &str| {
            assert!(d
                .attachment_preview(&json!({"session_id":session.session_id,"relative_path":rel}))
                .is_err());
            assert!(d
                .resolve_turn_attachments(
                    &journal,
                    "",
                    &[json!({"name":"other.txt","relative_path":rel})]
                )
                .is_err());
        };
        refuse("other.txt");
        #[cfg(unix)]
        {
            let batch = root.join("attachments-abcdef1234");
            std::fs::create_dir(&batch).unwrap();
            std::os::unix::fs::symlink(root.join("other.txt"), batch.join("alias.txt")).unwrap();
            refuse("attachments-abcdef1234/alias.txt");
        }
        let unbound = tempfile::tempdir().unwrap();
        let external = d
            .new_session(&json!({"model":"fixture","cwd":unbound.path()}))
            .unwrap();
        let upload = d
            .upload_attachment(
                &json!({"session_id":external.session_id,"name":"a.txt","data_base64":"YQ=="}),
            )
            .unwrap();
        assert_eq!(std::fs::read_dir(unbound.path()).unwrap().count(), 0);
        let preview = d
            .attachment_preview(
                &json!({"session_id":external.session_id,"relative_path":upload["relative_path"]}),
            )
            .unwrap();
        assert_eq!(preview["text_preview"], "a");
    }

    #[tokio::test]
    async fn staged_upload_moves_into_session_workspace_on_resolve() {
        let root = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();

        let staged = d
            .upload_attachment(&json!({
                "name": "sample.txt",
                "data_base64": BASE64_STANDARD.encode(b"staged hello")
            }))
            .unwrap();
        let staged_id = staged["staged_id"].as_str().unwrap().to_owned();
        assert!(root
            .path()
            .join("staged_uploads")
            .join(&staged_id)
            .join("sample.txt")
            .is_file());
        assert!(staged.get("staged_path").is_none());

        let created = d.new_session(&json!({"model": "fixture"})).unwrap();
        let journal = d.open_client_journal(&created.session_id).unwrap();
        let session_cwd = PathBuf::from(&created.cwd);

        let resolved = d
            .resolve_turn_attachments(
                &journal,
                "",
                &[json!({
                    "name": "sample.txt",
                    "staged_id": staged_id,
                    "media_type": "text/plain"
                })],
            )
            .unwrap();

        assert!(resolved.media_parts.is_empty());
        assert_eq!(resolved.attachment_metas.len(), 1);
        let rel = resolved.attachment_metas[0]["relative_path"]
            .as_str()
            .unwrap();
        assert!(rel.starts_with(&format!("attachments-{staged_id}/")));
        assert!(session_cwd.join(rel).is_file());
        assert!(resolved.effective_prompt.contains("[Attached file:"));
        assert!(resolved.effective_prompt.contains("staged hello"));
    }

    #[tokio::test]
    async fn new_session_allocates_managed_space_when_cwd_omitted_or_blank() {
        let root = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();

        for params in [json!({}), json!({"cwd": null}), json!({"cwd": "   "})] {
            let res = d.handle_request(RpcRequest::new("1", "new", params)).await;
            assert!(res.error.is_none(), "{res:?}");
            let result = res.result.unwrap();
            assert_eq!(result["managed_space"], true);
            assert_eq!(result["session"]["managed_space"], true);
            let cwd = result["session"]["cwd"].as_str().unwrap();
            assert!(Path::new(cwd).is_dir());
            assert!(cwd.replace('\\', "/").contains("/conversations/"));
        }

        // Non-empty non-directory cwd still fails cleanly.
        let missing = root.path().join("does-not-exist");
        let err = d
            .handle_request(RpcRequest::new(
                "2",
                "new",
                json!({"cwd": missing.to_string_lossy()}),
            ))
            .await
            .error
            .unwrap();
        assert!(err.message.contains("cwd is not a directory"));
    }

    #[tokio::test]
    async fn desktop_project_attachment_previews_and_resolves_on_standalone_daemon() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(home.path())).unwrap();

        let session = d
            .new_session(&json!({"model": "fixture", "cwd": project.path()}))
            .unwrap();
        let journal = d.open_client_journal(&session.session_id).unwrap();

        // Simulate a Desktop-imported project file and directory under <cwd>.
        let slot_file = project
            .path()
            .join("attachments-abcdef1234")
            .join("1")
            .join("doc.txt");
        std::fs::create_dir_all(slot_file.parent().unwrap()).unwrap();
        std::fs::write(&slot_file, b"desktop project doc").unwrap();

        let slot_dir = project
            .path()
            .join("attachments-abcdef1234")
            .join("2")
            .join("bundle");
        std::fs::create_dir_all(&slot_dir).unwrap();
        std::fs::write(slot_dir.join("a.txt"), b"12345").unwrap();
        std::fs::write(project.path().join("unrelated.txt"), b"nope").unwrap();

        // Preview works for Desktop-imported slot file, while unrelated files stay blocked.
        let preview = d
            .attachment_preview(&json!({
                "session_id": session.session_id,
                "relative_path": "attachments-abcdef1234/1/doc.txt"
            }))
            .unwrap();
        assert_eq!(preview["name"], "doc.txt");
        assert_eq!(preview["text_preview"], "desktop project doc");
        assert!(d
            .attachment_preview(&json!({
                "session_id": session.session_id,
                "relative_path": "unrelated.txt"
            }))
            .is_err());

        // Turn resolution formats inside-cwd file with relative_path and computes non-zero dir size.
        let resolved_desktop = d
            .resolve_turn_attachments(
                &journal,
                "inspect",
                &[
                    json!({
                        "name": "doc.txt",
                        "relative_path": "attachments-abcdef1234/1/doc.txt"
                    }),
                    json!({
                        "name": "bundle",
                        "relative_path": "attachments-abcdef1234/2/bundle",
                        "media_type": "inode/directory"
                    }),
                ],
            )
            .unwrap();
        assert!(resolved_desktop
            .effective_prompt
            .contains("[Attached file: attachments-abcdef1234/1/doc.txt (19 B)]"));
        assert!(resolved_desktop
            .effective_prompt
            .contains("[Attached folder: attachments-abcdef1234/2/bundle]"));
        assert_eq!(resolved_desktop.attachment_metas[1]["size_bytes"], 5);

        // Mobile upload on an unbound external session stays in session uploads (never writes to project)
        // and injects truthful outside-workspace prompt framing with up to 16,000-char excerpt.
        let long_body = "x".repeat(6000);
        let uploaded = d
            .upload_attachment(&json!({
                "session_id": session.session_id,
                "name": "notes.txt",
                "data_base64": BASE64_STANDARD.encode(long_body.as_bytes())
            }))
            .unwrap();
        let rel = uploaded["relative_path"].as_str().unwrap();
        assert!(!project.path().join(rel).exists());

        let resolved_upload = d
            .resolve_turn_attachments(
                &journal,
                "review",
                &[json!({"name": "notes.txt", "relative_path": rel})],
            )
            .unwrap();
        assert!(resolved_upload.effective_prompt.contains(
            "[Attached file: notes.txt (5.9 KB), stored in session uploads outside project workspace]"
        ));
        assert!(!resolved_upload
            .effective_prompt
            .contains(&format!("[Attached file: {rel}")));
        assert!(resolved_upload.effective_prompt.contains(&long_body));
    }

    #[tokio::test]
    async fn upload_attachment_with_null_session_id_stages_cleanly() {
        let root = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();

        let req = RpcRequest::new(
            "1",
            "upload_attachment",
            json!({
                "session_id": null,
                "name": "draft.txt",
                "data_base64": BASE64_STANDARD.encode(b"null sid ok")
            }),
        );
        assert!(d.mutation_target_session(&req).is_none());

        let res = d.handle_request(req).await;
        assert!(res.error.is_none(), "{res:?}");
        let result = res.result.unwrap();
        let staged_id = result["staged_id"].as_str().unwrap();
        assert!(root
            .path()
            .join("staged_uploads")
            .join(staged_id)
            .join("draft.txt")
            .is_file());
    }

    #[tokio::test]
    async fn staged_attachments_reject_duplicates_and_roll_back_on_partial_failure() {
        let root = tempfile::tempdir().unwrap();
        let d = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();

        let s1 = d
            .upload_attachment(&json!({
                "name": "first.txt",
                "data_base64": BASE64_STANDARD.encode(b"one")
            }))
            .unwrap()["staged_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let s2 = d
            .upload_attachment(&json!({
                "name": "second.txt",
                "data_base64": BASE64_STANDARD.encode(b"two")
            }))
            .unwrap()["staged_id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Duplicate staged_id is rejected at both param parsing and turn resolution.
        let dup_params = json!({
            "attachments": [
                {"name": "first.txt", "staged_id": s1},
                {"name": "first.txt", "staged_id": s1.to_ascii_uppercase()}
            ]
        });
        assert!(parse_attachments_param(&dup_params).is_err());

        let created = d.new_session(&json!({"model": "fixture"})).unwrap();
        let journal = d.open_client_journal(&created.session_id).unwrap();
        let session_cwd = PathBuf::from(&created.cwd);

        assert!(d
            .resolve_turn_attachments(
                &journal,
                "",
                &[
                    json!({"name": "first.txt", "staged_id": s1}),
                    json!({"name": "first.txt", "staged_id": s1}),
                ],
            )
            .is_err());

        // Induce a partial failure on the second staged file and verify rollback + clean retry.
        let blocker = session_cwd.join(format!("attachments-{s2}"));
        std::fs::create_dir(&blocker).unwrap();

        let batch = vec![
            json!({"name": "first.txt", "staged_id": s1}),
            json!({"name": "second.txt", "staged_id": s2}),
        ];
        assert!(d.resolve_turn_attachments(&journal, "", &batch).is_err());
        assert!(
            !session_cwd.join(format!("attachments-{s1}")).exists(),
            "earlier created batch dir must be rolled back on partial failure"
        );
        assert!(root
            .path()
            .join("staged_uploads")
            .join(&s1)
            .join("first.txt")
            .is_file());
        assert!(root
            .path()
            .join("staged_uploads")
            .join(&s2)
            .join("second.txt")
            .is_file());

        std::fs::remove_dir(&blocker).unwrap();
        let resolved = d.resolve_turn_attachments(&journal, "", &batch).unwrap();
        assert_eq!(resolved.attachment_metas.len(), 2);
        assert!(session_cwd
            .join(format!("attachments-{s1}/first.txt"))
            .is_file());
        assert!(session_cwd
            .join(format!("attachments-{s2}/second.txt"))
            .is_file());
    }
}

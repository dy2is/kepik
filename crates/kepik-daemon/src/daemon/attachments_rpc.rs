//! File and image attachment upload, workspace-confined preview, and turn
//! materialization (`upload_attachment`, `attachment_preview`, and chat/queue
//! attachment resolution).

use super::{create_private_dir, create_private_dir_all, is_managed_conversation_path, Daemon};
use crate::wire::{invalid, session_id_from};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use kepik_core::provider::MediaPart;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

pub(crate) const MAX_ATTACHMENT_DECODED_BYTES: usize = 12 * 1024 * 1024;
const MAX_ATTACHMENT_BASE64_CHARS: usize = 17 * 1024 * 1024;
const MAX_IMAGE_MEDIA_BYTES: usize = 8 * 1024 * 1024;
const MAX_PREVIEW_IMAGE_BYTES: u64 = MAX_IMAGE_MEDIA_BYTES as u64;
const MAX_IMAGES_PER_TURN: usize = 6;
const MAX_ATTACHMENTS_PER_TURN: usize = 16;
const MAX_UPLOAD_TEXT_PREVIEW_CHARS: usize = 400;
const MAX_PREVIEW_TEXT_BYTES: usize = 32 * 1024;
const MAX_PROMPT_EXCERPT_CHARS: usize = 4000;
const MAX_FILENAME_CHARS: usize = 120;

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
    for item in items {
        if item.get("data_base64").is_some() {
            return Err(invalid("Use upload_attachment before sending a message."));
        }
        let mut parsed: AttachmentInput = serde_json::from_value(item.clone())
            .map_err(|_| invalid("Invalid attachment entry."))?;
        parsed.name = sanitize_attachment_filename(&parsed.name)?;
        if let Some(id) = &parsed.staged_id {
            validate_upload_id(id)?;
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
        let mime = infer_mime_type(&parsed.name, parsed.media_type.as_deref());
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
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.ends_with(['/', '\\'])
        || trimmed.contains("..")
    {
        return Err(invalid("Invalid attachment filename."));
    }
    let leaf = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    if leaf.is_empty() || leaf == "." || leaf == ".." {
        return Err(invalid("Invalid attachment filename."));
    }
    let mut sanitized: String = leaf
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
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

fn confined_entry(root: &Path, rel: &Path, allow_dir: bool) -> io::Result<PathBuf> {
    let root = root
        .canonicalize()
        .map_err(|_| invalid("Attachment storage is unavailable."))?;
    let file = root.join(rel);
    let canonical = file
        .canonicalize()
        .map_err(|_| invalid("Attachment not found."))?;
    if canonical != file || !canonical.starts_with(&root) {
        return Err(invalid("Attachment links are not allowed."));
    }
    let meta = std::fs::symlink_metadata(&canonical)?;
    if meta.is_file() || (allow_dir && meta.is_dir()) {
        Ok(canonical)
    } else {
        Err(invalid("Attachment is not a regular file."))
    }
}

fn save_upload(root: &Path, batch: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
    let dir = root.join(batch);
    create_private_dir(&dir)?;
    let mut file = std::fs::File::create_new(dir.join(name))?;
    file.write_all(bytes)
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

fn is_image_mime(mime: &str) -> bool {
    matches!(
        base_mime(mime).to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}

fn infer_mime_type(name: &str, supplied: Option<&str>) -> String {
    if let Some(raw) = supplied.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = base_mime(raw).to_ascii_lowercase();
        if lower != "application/octet-stream" {
            return lower;
        }
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" | "env" | "gitignore" => "text/plain",
        "json" => "application/json",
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
    }
    .to_owned()
}

fn extract_utf8_preview(bytes: &[u8], max_chars: usize) -> Option<String> {
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) if err.error_len().is_none() => {
            std::str::from_utf8(&bytes[..err.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    if text.contains('\0') {
        return None;
    }
    Some(text.chars().take(max_chars).collect())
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
    pub(super) fn attachment_root(&self, journal: &kepik_core::Journal) -> io::Result<PathBuf> {
        let meta = journal.meta();
        if let Some(cwd) = meta
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let path = Path::new(cwd);
            let project = self.config.project_files_for(path)?;
            if let Some(files) = project {
                return Ok(files.workspace_root().to_owned());
            }
            if is_managed_conversation_path(&self.config.kepik_home, cwd)
                && path
                    .canonicalize()
                    .is_ok_and(|actual| super::session_cwd_matches(&actual.to_string_lossy(), cwd))
            {
                return Ok(path.to_owned());
            }
        }
        let dir = journal.session_dir().join("uploads");
        create_private_dir_all(&dir)?;
        Ok(dir)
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
        let media_type =
            infer_mime_type(&safe_name, params.get("media_type").and_then(Value::as_str));
        let is_image = is_image_mime(&media_type);
        let text_preview = if is_image {
            None
        } else {
            extract_utf8_preview(&bytes, MAX_UPLOAD_TEXT_PREVIEW_CHARS)
        };

        if is_image && bytes.len() > MAX_IMAGE_MEDIA_BYTES {
            return Err(invalid("Image exceeds 8 MiB per-image limit."));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (rel_path, staged_id) = if ["session_id", "session", "sid"]
            .iter()
            .any(|key| params.get(key).is_some())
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
        let canonical_file = confined_entry(&self.attachment_root(&journal)?, &rel_path, false)?;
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
            let preview = extract_utf8_preview(&buf, MAX_PREVIEW_TEXT_BYTES);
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

    pub(crate) fn resolve_turn_attachments(
        &self,
        root: &Path,
        raw_prompt: &str,
        attachments: &[Value],
    ) -> io::Result<ResolvedTurnAttachments> {
        let mut effective_prompt = raw_prompt.to_owned();
        let mut media_parts = Vec::new();
        let mut attachment_metas = Vec::with_capacity(attachments.len());
        let mut pending = Vec::new();
        for raw in attachments {
            let parsed: AttachmentInput = serde_json::from_value(raw.clone())
                .map_err(|_| invalid("Invalid attachment metadata."))?;
            let name = sanitize_attachment_filename(&parsed.name)?;
            let media_type = infer_mime_type(&name, parsed.media_type.as_deref());
            let is_image = is_image_mime(&media_type);
            let (path, rel) = if let Some(id) = &parsed.staged_id {
                validate_upload_id(id)?;
                if self.config.paired_read_only() {
                    return Err(invalid("This project is read-only."));
                }
                let staging = self.config.kepik_home.join("staged_uploads");
                let path = confined_entry(&staging, &Path::new(id).join(&name), false)?;
                let batch = format!("attachments-{id}");
                let rel = format!("{batch}/{name}");
                (path, rel)
            } else {
                let rel = parsed
                    .relative_path
                    .ok_or_else(|| invalid("Missing attachment path."))?;
                let path = confined_entry(
                    root,
                    &validate_import_path(&rel)?,
                    media_type == "inode/directory",
                )?;
                (path, rel)
            };
            let mut size_bytes = 0;
            let mut text_preview = None;
            if path.is_dir() {
                effective_prompt.push_str(&format!("\n\n[Attached folder: {rel}]"));
            } else {
                let bytes = read_attachment(&path)?;
                size_bytes = bytes.len();
                if is_image {
                    if media_parts.len() >= MAX_IMAGES_PER_TURN
                        || size_bytes > MAX_IMAGE_MEDIA_BYTES
                    {
                        return Err(invalid("A turn allows up to six images of 8 MiB each."));
                    }
                    media_parts.push(MediaPart {
                        media_type: media_type.clone(),
                        data: BASE64_STANDARD.encode(&bytes),
                    });
                } else {
                    let size = format_byte_size(size_bytes as u64);
                    effective_prompt.push_str(&format!("\n\n[Attached file: {rel} ({size})]"));
                    if let Some(excerpt) = extract_utf8_preview(&bytes, MAX_PROMPT_EXCERPT_CHARS) {
                        text_preview = Some(
                            excerpt
                                .chars()
                                .take(MAX_UPLOAD_TEXT_PREVIEW_CHARS)
                                .collect::<String>(),
                        );
                        effective_prompt.push_str("\n[File excerpt]\n");
                        effective_prompt.push_str(&excerpt);
                        effective_prompt.push_str("\n[/File excerpt]");
                    }
                }
                if let Some(id) = parsed.staged_id {
                    pending.push((id, path, name.clone(), bytes));
                }
            }
            attachment_metas.push(json!({
                "name": name,
                "relative_path": rel,
                "media_type": media_type,
                "size_bytes": size_bytes,
                "is_image": is_image,
                "text_preview": text_preview,
            }));
        }
        // Validate the entire batch before consuming any staged draft.
        for (id, _, name, bytes) in &pending {
            save_upload(root, &format!("attachments-{id}"), name, bytes)?;
        }
        for (_, path, _, _) in pending {
            let _ = std::fs::remove_file(&path);
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir(dir);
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
mod tests {
    use super::*;
    use crate::config::DaemonConfig;
    use kepik_types::RpcRequest;

    const ONE_BY_ONE_PNG_B64: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";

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
        let root = Path::new(&session.cwd);
        std::fs::write(root.join("other.txt"), "not imported").unwrap();
        let refuse = |rel: &str| {
            assert!(d
                .attachment_preview(&json!({"session_id":session.session_id,"relative_path":rel}))
                .is_err());
            assert!(d
                .resolve_turn_attachments(
                    root,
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
        let session_cwd = PathBuf::from(&created.cwd);

        let resolved = d
            .resolve_turn_attachments(
                &session_cwd,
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
}
